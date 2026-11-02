# Per-dock terminal groups

Status: design only, nothing implemented. Written 2026-11-02.

## Problem

A terminal tab dragged out of a dock moves the whole terminal panel with every tab in it.
The cause is structural: there is one `TerminalPanelData` with one `TerminalTabInfo`, one
terminal layer mounted once in the workbench (`terminal_layer_content`), and one placement
(`PanelKind::Terminal`, `terminal_in_stage`, the panel order). A drag can only say "move
the terminal panel". Stopgap `d45cc486` allows a tab drag only when the panel has a single
tab.

## Target

A tab moves alone. Each dock that holds terminals owns its own tab group, and a tab
relocates between groups by `SurfaceId` (`DockSet::move_surface`) without recreating its
PTY or scrollback.

## Measured surface area

62 references to `terminal_in_stage` / `PanelKind::Terminal` across `lapce-app/src`, plus
the `Focus::Panel(PanelKind::Terminal)` addressing (about 30 sites, see `surfaces.md`
"Step 5 re-scoped"). The terminal state types are `TerminalPanelData` (`tab_info`, `debug`,
`breakline`) and `TerminalTabInfo { active, tabs }` in `terminal/panel.rs`.

## Approach (smallest steps, each shippable)

1. **Group by dock, one shared store.** Keep a single list of `TerminalTabData` (the
   payload store, keyed by `SurfaceId`) and add `dock_of: SurfaceId -> Dock` from
   `DockSet`. `tab_info` becomes a per-dock projection (`TerminalTabInfo` for a dock =
   the tabs whose dock matches, plus that dock's active index). No PTY is touched.
2. **Mount one terminal layer per occupied dock.** The existing single layer follows one
   placeholder; generalise it to follow one placeholder per dock that has terminal tabs.
   Views are keyed by `SurfaceId`, so moving a tab re-parents its view.
3. **Drag payload.** Add `DragContent::Surface(SurfaceId)` so a terminal tab drags as
   itself; drop targets call `DockSet::move_surface`. Keep `DragContent::Panel` for
   panel icons. Remove the sole-tab guard from `d45cc486`.
4. **Retire special cases.** `terminal_in_stage` and the terminal's entry in the panel
   order are replaced by the dock lookup; delete `PanelKind::Terminal` only if the saved
   panel order is replaced by `DockSet` (see `surfaces.md`).
5. **Persistence.** Store each terminal's dock with its saved pane (`WorkspaceSnapshot`
   terminal records); older snapshots restore into the bottom dock.

## Risks

- Focus routing: `Focus::Panel(PanelKind::Terminal)` must become "focused terminal
  group", or key input stops reaching the shell.
- Debug/run panes share `TerminalPanelData::debug`; they stay in one group (bottom).
- Hidden-terminal cost (roadmap 4.5): measure idle CPU after step 2.

## Verification (needs the running app)

Two tabs in the bottom dock; drag one to the right dock; the other stays; both shells keep
their prompts and scrollback; drag back; restart restores both docks.
