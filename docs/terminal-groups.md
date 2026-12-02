# Per-dock terminal groups

Status: steps 1–5 are in behind `[terminal] docked-groups` (default **on** since 2026-12-02,
partly verified: a workspace opens with a tab in the stage and one in the bottom dock; the
drag and right-dock paths are not yet observed in a running window): a tab drags as its own
`SurfaceId`, the drop re-docks that one tab, and three docks can hold a group — the terminal
panel's own dock, the stage, and the right dock, which reserves a slice above its panels.

No other dock reserves a group; a tab recorded there (or in the right dock while it is
collapsed) is drawn by the panel's group instead of disappearing.
Written 2026-11-02, step 1 landed 2026-11-16, step 2 first pass 2026-11-16, step 2
mount-once 2026-11-17, step 3 per-tab drag 2026-11-17, step 4 dock-typed placement
2026-11-17, grouped layout on by default and the stage tab seeded 2026-12-02.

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
   Mount-once (2026-11-17): the pass above mounted one `tab` widget per group, so a tab
   that *moved between groups* would be remounted and its PTY recreated. The two layers
   are gone. The workbench mounts **one terminal layer** spanning itself
   (`pointer_events_none`; its children take input), and the layer holds three things per
   active workspace: the dock group's bar, the stage group's bar, and **one** `dyn_stack`
   over every tab of the panel (`terminal_tab_views`). Each tab places itself absolutely
   at its group's content rectangle (`content_rect`, the dock placeholder minus the bar
   height the bar publishes into `terminal_bar_height` / `terminal_stage_bar_height`) and
   is shown only while it is its group's focused tab (`group_active_tab_id`). Which group
   a tab belongs to is `group_for(surface id, stage strip, grouped, in_stage)` — pure,
   three tests, the same rule as `group_indices`. A crossing is now a style change, so
   step 3's per-tab move cannot reach `TerminalView::drop`. `TabStrip`, `DockSet` and
   `tab_info` are untouched: the store stays shared and the per-dock bars stay
   projections of it.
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
   This is the design that landed on 2026-11-17, as one workbench-wide layer holding one
   tab stack rather than a layer per tab: a bar belongs to a group and a view to a tab.
   Or give **each dock its own `TerminalPanelData`**, so a tab never crosses at all and a
   move becomes a transfer of the payload — that also retires the panel-order special case
   (step 4) and makes new-tab-in-this-dock natural. The stage's drop zone (2026-11-17)
   moves the whole group only, so it does not cross a tab.
3. **Drag payload. (Done 2026-11-17.)** `DragContent::Surface(SurfaceId)` exists, so a
   terminal tab drags as itself, and every drop path moves that tab with
   `DockSet::move_surface` through `WindowTabData::move_terminal_tab_to_dock`: the three
   panel containers use the dropped container's dock, and the stage zone puts the tab in
   the stage group without moving the panel. `tab_info` and the panel's own placement are
   untouched, so the tab keeps its shell — the mount-once layer above is what makes that
   safe. `DragContent::Panel` stays for panel icons and still moves the whole group;
   `is_panel()` covers both payloads so the drop zones highlight for either. The payload
   depends on state: with `docked-groups` on and the panel in a real dock a tab produces
   `Surface` and the sole-tab guard from `d45cc486` no longer applies. With grouping off,
   or the panel in the stage, it still produces `Panel(Terminal)` behind that guard,
   because there a second group cannot exist and a one-tab move would have nowhere to
   render. The `terminal-drag:` line now logs the surface and the payload kind.
4. **Retire special cases.** `terminal_in_stage` and the terminal's entry in the panel
   order are replaced by the dock lookup; delete `PanelKind::Terminal` only if the saved
   panel order is replaced by `DockSet` (see `surfaces.md`).
   First half (2026-11-17): the stage flag is read in exactly one place now,
   `PanelData::terminal_dock(tracked)`, and everything downstream asks in `Dock` —
   `slot_for` turns a dock into a rectangle, `group_for` takes the panel's own dock, and
   the drag payload tests `terminal_dock(false) != Dock::Stage`. A tab drop is honest for
   the same reason: `move_terminal_tab_to_dock` refuses a lone tab on a dock that has no
   placeholder (`tab_dock_accepted`), because the strip record it would write names a
   group nothing draws. Before this, a tab dragged onto the right dock moved its record
   while the tab kept rendering in the primary group — a record that disagreed with the
   screen.    One new test plus the four existing group tests rewritten to pass a dock.
   Membership from the record (2026-11-18): the projection no longer reads the stage strip
   as a second source of truth. `group_indices` takes one recorded dock per tab
   (`recorded_docks` → `DockSet::dock_of`) and asks `renders_group(dock, panel_dock)` —
   the stage and the panel's own dock draw a group, nothing else does. So the panel's
   group keeps its own tabs *and* every tab whose record names a dock with no group, or
   which has no record at all: a stale record still renders instead of vanishing, which is
   the property the old complement rule existed for. The stage group keeps only its own,
   and stays empty while the panel itself sits in the stage (`sync_terminal_dock` records
   every tab there, and the duplicate bar is hidden anyway). Three tests pin the fallback,
   the panel-in-stage case and the unrecorded tab. `renders_group` is also the place a
   dock gains a group: give it a placeholder in `slot_for` and the predicate, not the
   projection, is what changes.
   Second half (2026-11-18): the third group. `TerminalGroup` is dock-typed —
   `Panel` (the dock the panel occupies, dynamic), `Dock(Stage)`, `Dock(Right)` — and the
   docks that reserve a group are one list, `WindowTabData::hosted_terminal_docks`: the
   stage always, the right dock while it is shown. `group_indices`, `group_for` and
   `tab_dock_accepted` all take that list, so a dock gains or loses a group in one place.
   The right dock reserves space in its column (`PanelData::terminal_right_slot`, an
   `empty()` above the dock's panels, hidden unless the workspace's right strip holds
   tabs), and the mounted layer places that group's bar and tabs at that rectangle. A
   collapsed right dock is not hosted, so its tabs fall back to the panel's group rather
   than being drawn into a zero-width column. This is the smallest form of the per-dock
   `TerminalPanelData` design in the risks section: one shared tab store, a placeholder per
   hosting dock, and no second panel.
   **Not observed**: the reserved slice's height against the dock's own panels, and the
   collapse/expand path, were not exercised in a window; the layout defaults are untouched
   while the setting is off (`slot_placeholder` is hidden and `right_group` is false).
5. **Persistence. (Done 2026-11-17.)** `TerminalTabSnapshot` gained a `dock` field
   (`Dock` is now `serde` + `Default = Bottom`, written as `"dock":"stage"`), filled from
   the live strip in `WindowTabData::terminal_tabs_for` because a surface id only exists
   for the session that minted it. Restore applies a record's dock to the freshly created
   surface at the same position, so a grouped layout comes back where it was. Records
   written before the field — and the older flat `{title, cwd}` form — deserialize to the
   bottom dock, which is exactly the pre-group layout. Three tests: the round trip writes
   `stage` and parses it back, a record without a dock gets `Bottom`, and the flat form
   still parses.

6. **Reordering inside a group. (Done 2026-12-02.)** A tab dropped on the near or far half of
   a neighbour in the *same* bar reorders instead of re-docking. `reorder_target` (pure, three
   tests) turns the drop side into the final index after remove-then-insert;
   `TerminalTabInfo::reorder` moves the tab in the panel's list, which is the order every bar
   renders, and keeps focus on the tab that had it (by id, like `TabStrip::reorder`); and
   `WindowTabData::reorder_terminal_tab` reorders the dock's strip too, so the record the dock
   hands back on restore agrees with the bar. A drop on another group's bar is refused there and
   falls through to that dock's drop zone, which re-docks the tab as before. Dropping on the near
   half of a direct neighbour is a no-op, so a wiggle in place cannot shuffle a strip. Each bar
   draws a 3 px indicator on the side the tab would land on, mirroring the editor tab bar. Only
   reachable while `[terminal] docked-groups` is on, because that is when a tab drags as a surface
   at all.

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

With `[terminal] docked-groups = true`: two tabs in the bottom dock; drag one to the stage
and one to the right dock; the third stays; every shell keeps its prompt and scrollback;
drag each back; restart restores all three docks. Drag one tab onto the far half of another in
the same bar — it takes that place, the shell keeps running, and the indicator follows the
pointer; then drop it on another group's bar — it changes dock rather than reordering. Independently, the default layout (setting
off) must still draw the bottom terminal under its bar, and collapsing the right dock with a
tab parked in it must show that tab in the panel's group rather than an empty column.
