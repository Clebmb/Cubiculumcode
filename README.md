<h1 align="center">
  <!-- TODO(phase-0): replace with Pentacode logo artwork -->
  <img src="extra/images/logo.png" width=200 height=200/><br>
  Pentacode
</h1>

<h4 align="center">Agent-first, terminal-first code editor</h4>

Pentacode is written in Rust with a UI in [Floem](https://github.com/lapce/floem), uses
[Rope Science](https://xi-editor.io/docs/rope_science_00.html) for text, and renders through
[wgpu](https://github.com/gfx-rs/wgpu).

The editor is one tab among several. The primary surface is a terminal, because that is where
coding agents such as `claude`, `codex` and `freebuff` run. Pentacode does not ship an agent; it aims
to be the best place to run several of them at once.

## Status

Pentacode is in active development. The workspace, docking and multi-project features in the roadmap
are not implemented yet; today this is the editor with the new identity, theme and configuration
layout.

## Features

* Built-in LSP support: completion, diagnostics and code actions
* Modal editing (Vim-like, toggleable)
* Built-in terminal
* Remote development support
* Plugins compiled to [WASI](https://wasi.dev/)

## Building

See the [build guide](docs/building-from-source.md).

## License

Apache License 2.0. Pentacode is derived from Lapce, Copyright the Lapce contributors; see
[`LICENSE`](LICENSE).
