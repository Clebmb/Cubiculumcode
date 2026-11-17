# Per-dock terminal groups

Status: step 1 (the model) is in, and step 2 has a stage-only first pass behind
`[terminal] docked-groups` (default off, not yet verified in a running window); the other
docks and the drag payload are not.
Written 2026-11-02, step 1 landed 2026-11-16, step 2 first pass 2026-11-16.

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

1. **Group by dock, one shared store. (Done 2026-11-16.)** Keep a single list of
   `TerminalTabData` (the payload store, keyed by `SurfaceId`) and take
   `dock_of: SurfaceId -> Dock` from `DockSet`. `tab_info` becomes a per-dock projection.
   Landed pieces: `DockSet::dock_of` / `move_surface` (already there),
   `PanelPosition::dock()` / `PanelContainerPosition::dock()` (a place maps to exactly one
   dock), `TabStrip::filtered` (order and focus from the dock strip, membership from the
   live tabs, with four tests) and `TerminalTabInfo::strip_in_dock` +
   `surface_id`/`surface_ids` (one definition of a tab's surface identity). No PTY is
   touched and nothing renders from it yet, which is the point of doing this half first.
   The record also follows the panel now: `PanelData::terminal_dock` names the dock the
   group occupies (stage included), `DockSet::move_all` moves a whole group in tab order,
   and `WindowTabData::sync_terminal_dock` runs on Move Terminal to Right/Bottom/Stage,
   Reset Layout and a panel drop. Before that, moving the panel left the strip claiming
   the bottom dock — a record `strip_in_dock` would have rendered as an empty group.
2. **Mount one terminal layer per occupied dock. (Stage first pass 2026-11-16, behind
   `[terminal] docked-groups`.)** The single layer that followed one placeholder is now
   two layers when the setting is on: the primary layer follows `terminal_slot` and the
   stage layer follows `terminal_stage_slot`, with the stage placeholder shown whenever a
   stage group exists. Membership is a partition rather than a lookup —
   `terminal_view::group_tabs` renders the tabs the workspace's stage strip holds in the
   stage layer and *everything else* in the primary layer — so a tab whose dock record is
   stale still renders instead of vanishing. Activation moved with it: a tab press used
   to write the loop index into `tab_info.active`, which points at the wrong tab once a
   layer shows a subset, so it now resolves the tab's identity in `tab_info.tabs`. A
   layer's focused tab is the projection's own active index, so each tab bar underlines
   its own tab.
   The partition itself is `group_indices`, a pure function over surface ids and the
   panel's tab list (four tests). It carries one rule worth keeping: while the terminal
   panel sits in the stage, `sync_terminal_dock` puts every tab in the stage strip, so the
   primary layer is the *whole* list there and the (hidden) stage layer renders nothing.
   The naive split left both layers empty except the stage one, and the hidden layer must
   stay empty or a tab's terminal view would be mounted twice.
   Known limitation of this pass: the two layers are mounted as separate `tab` widgets,
   so a tab that *moves between groups* is remounted and its PTY recreated. No user path
   does that yet (`sync_terminal_dock` moves a whole group, and the sole-tab guard still
   limits drags), but step 3 must not carry tabs across groups until the views are mounted
   once, or scrollback is lost on every crossing.
   The projection reads `docked-groups` and `terminal_in_stage` *tracked* (2026-11-17), so
   flipping the setting at runtime or moving the panel into the stage re-partitions the
   layers by itself instead of waiting for an unrelated change.
   Double mount fixed (2026-11-17): with the setting **off**, `group_tabs` returned the
   whole tab list for every group, and the stage layer is mounted in the workbench whether
   or not it is shown. So the default layout mounted a second `TerminalView` for every
   tab — two views on one `TermId`, each closing the shell on drop, and the hidden one
   still consuming terminal events. `group_indices` now takes `grouped` and keeps nothing
   for `Stage` while the setting is off (two tests: the stage layer is empty, the primary
   layer still holds the whole list even with a stale stage strip). Only the primary layer
   ever renders tabs until grouping is enabled.
   Still open: docks other than the stage (right and rail have no placeholder of their
   own), and the panel-order special case that keeps a second group out of another
   container.
   Reachability (2026-11-17): with only whole-group moves in place, no user path parks a
   tab in the stage strip while the panel sits in another dock — `sync_terminal_dock`
   either moves every tab into the panel's dock or (panel in the stage) puts them all in
   the stage, and a saved `stage` record is only written in that same state. So the stage
   layer cannot show a second group yet; it needs step 3's per-tab moves, which need the
   mount-once crossing below.
   The crossing is a real kill, not a cosmetic remount: `terminal/view.rs` ends with
   `impl Drop for TerminalView { self.proxy.terminal_close(self.term_id) }`, so a tab that
   changes layer closes its shell. Two designs avoid it. Mount **one layer per tab**: each
   tab follows its dock's placeholder the way the editor and the terminal panel already do,
   with the tab bars staying per dock — smallest change to the model, one group store kept.
   Or give **each dock its own `TerminalPanelData`**, so a tab never crosses at all and a
   move becomes a transfer of the payload — that also retires the panel-order special case
   (step 4) and makes new-tab-in-this-dock natural. The stage's drop zone (2026-11-17)
   moves the whole group only, so it does not cross a tab.
3. **Drag payload.** Add `DragContent::Surface(SurfaceId)` so a terminal tab drags as
   itself; drop targets call `DockSet::move_surface`. Keep `DragContent::Panel` for
   panel icons. Remove the sole-tab guard from `d45cc486`.
4. **Retire special cases.** `terminal_in_stage` and the terminal's entry in the panel
   order are replaced by the dock lookup; delete `PanelKind::Terminal` only if the saved
   panel order is replaced by `DockSet` (see `surfaces.md`).
5. **Persistence. (Done 2026-11-17.)** `TerminalTabSnapshot` gained a `dock` field
   (`Dock` is now `serde` + `Default = Bottom`, written as `"dock":"stage"`), filled from
   the live strip in `WindowTabData::terminal_tabs_for` because a surface id only exists
   for the session that minted it. Restore applies a record's dock to the freshly created
   surface at the same position, so a grouped layout comes back where it was. Records
   written before the field — and the older flat `{title, cwd}` form — deserialize to the
   bottom dock, which is exactly the pre-group layout. Three tests: the round trip writes
   `stage` and parses it back, a record without a dock gets `Bottom`, and the flat form
   still parses.

## Risks

- Focus routing: `Focus::Panel(PanelKind::Terminal)` must become "focused terminal
  group", or key input stops reaching the shell. The flag-on layers share one focus
  signal, so keystrokes follow whichever tab is active in the panel's list — correct for
  one group, wrong once two groups both hold focus.
- Both layers render the panel's tab list, so `tab_info.active` may name a tab that the
  focused layer does not show. Each layer clamps to its own list, which is why the stage
  bar underlines its own tab, but the shell that has *input* is still the active one.
- Debug/run panes share `TerminalPanelData::debug`; they stay in one group (bottom).
- Hidden-terminal cost (roadmap 4.5): measure idle CPU after step 2.

## Verification (needs the running app)

Two tabs in the bottom dock; drag one to the right dock; the other stays; both shells keep
their prompts and scrollback; drag back; restart restores both docks.
