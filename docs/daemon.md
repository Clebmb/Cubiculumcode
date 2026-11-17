# Terminal daemon (Phase 8) - design

Status: design only, not implemented. Decided without a review round; revisit before building.

## Today

- PTYs are owned by `lapce-proxy` (`terminal.rs`, created by `ProxyNotification::NewTerminal`,
  closed by `TerminalClose`). The app owns one proxy per project (`common.proxies`).
- The proxy is a child of the app. When the app exits the proxy exits and every PTY dies.
- On relaunch the app recreates shells and replays up to 200 lines of saved text
  (`WorkspaceInfo` scrollback). That is visual history, not reattachment.

## Goal

Terminals survive app quit and crash; relaunch reattaches to the same processes with
the true scrollback and alternate-screen state.

## Design

1. **Split the PTY owner from the proxy.** A new `cubiculumcode-ptyd` binary owns the PTYs. It keeps a raw
   output ring buffer per terminal (for example 1 MiB) instead of a parsed grid: on
   attach it replays those bytes and the app's existing parser (`terminal/raw.rs`)
   rebuilds colours, prompt marks and alternate-screen state. This is far smaller than
   moving the grid into the daemon, and the app keeps owning rendering.
2. **Transport.** (Built) loopback TCP on an ephemeral port with a 128-bit token, written to an info file only the user can read; std has no named pipes. Same framed messages.
   under the data dir. Framed messages reuse the proxy's existing RPC serialisation.
   The pipe is ACL-restricted to the current user.
3. **Lifetime.** The daemon starts on first terminal, keeps running with no clients, and
   exits when it holds no live PTY and no client for a grace period. A terminal's process
   ends only on `TerminalClose` or when the shell exits.
4. **Attach.** The proxy sends `Attach{term_id}`; the daemon replies with the buffered bytes then
   streams live output. `term_id` must be stable across
   launches: persist it in the workspace snapshot beside the existing pane record.
5. **Fallback.** If the daemon cannot start or the pipe is refused, the proxy owns PTYs
   exactly as now. The feature is additive.
6. **Security.** Scrollback is more sensitive than the text tail, so it stays in daemon
   memory only. `[terminal] restore-scrollback = false` also disables reattach snapshots.

## Work order

1. Extract `terminal.rs` PTY logic into a `lapce-ptyd` library used by both proxy and daemon.
2. Daemon binary plus framed protocol and attach/detach tests (pure Rust, no GUI).
3. Proxy client with fallback; persist stable `term_id`.
4. App: on restore, attach instead of spawn when the id is live; keep today's path otherwise.
5. Verify: start a long `ping -t`, kill the app (forced), relaunch, confirm the same PID
   and continuing output.

## Open risks

- A ring buffer can cut an escape sequence in half. `ring.rs` now tracks the escape
  state at the replay boundary and drops the rest of a cut `CSI`, `OSC` or string
  sequence, so a title or colour code is never replayed as text; a sequence that has not
  terminated by the newest byte replays nothing. Remaining: the replay can still start
  mid-frame (alternate screen, partial redraw), which is one visible glitch, and a
  program that is inside an `OSC` when the client attaches streams the rest of it live.
  ConPTY resize across reattach.
- Multi-window: one daemon, several apps; define who owns resize.
- Packaging: the daemon must ship in the MSI and be killed by uninstall.
