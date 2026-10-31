# Surfaces — Phase 2 design

Phase 2 unifies Lapce's two tab systems into one so a terminal, editor, file tree
or source-control view can live in any dock. Until it lands, every layout phase
(P3–P5) is blocked.

## The problem, precisely

| Today | Where |
| --- | --- |
| `EditorTabChild` has six variants: `Editor`, `DiffEditor`, `Settings`, `ThemeColorSettings`, `Keymap`, `Volt` | `lapce-app/src/editor_tab.rs` |
| `EditorTabChildInfo` mirrors those six for persistence | `lapce-app/src/editor_tab.rs` |
| Editor tab state lives in `EditorTabData.children`, a `Vec<(RwSignal<usize>, RwSignal<Rect>, EditorTabChild)>` keyed by `EditorTabId` | `lapce-app/src/editor_tab.rs` |
| `MainSplitData` owns `editor_tabs: RwSignal<im::HashMap<EditorTabId, RwSignal<EditorTabData>>>` | `lapce-app/src/main_split.rs` |
| Terminals have their own container: `TerminalTabData { scope, terminal_tab_id, active, terminals }` | `lapce-app/src/terminal/tab.rs` |
| Terminal tabs are managed by `TerminalPanelData` (`active_tab`, `new_tab`, `new_tab_run_debug`, `close_tab`, `next_tab`, `previous_tab`) over `tab_info` | `lapce-app/src/terminal/panel.rs` |
| Docks are a fixed enum, `PanelKind` (11 variants), placed by `default_position()` into six `PanelPosition` slots grouped into `PanelContainerPosition::{Left, Bottom, Right}` | `lapce-app/src/panel/{kind,position}.rs` |

Consequences: a terminal can never be a tab in the editor strip; an editor tab can
never sit in the terminal panel; and the right dock cannot host a terminal at all.
Both systems also implement their own tab insert/close/reorder semantics, which is
why the roadmap's "one behaviour, four docks" rule cannot hold today.

## The model

Implemented in `lapce-app/src/surface.rs` (no `floem` dependency, unit-tested):

- `Dock` — `Rail`, `Stage`, `Right`, `Bottom`. `Dock::opens_surface_chooser()` encodes
  roadmap invariant 3 (only the right dock asks what to open).
- `SurfaceKind` — Editor, Diff, Terminal, FileTree, SourceControl, Settings,
  ThemeColorSettings, Keymap, Volt.
- `SurfaceId` — stable identity that survives a dock move. `EditorTabChild::id()`
  already returns a stable `u64`, so the bridge composes it with the surface kind via
  `SurfaceId::from_parts` instead of minting new ids.
- `Surface` — id, kind, title, dirty flag. The concrete payload (editor buffer, PTY)
  stays in the existing per-kind stores, keyed by id.
- `TabStrip` — ordered tabs plus active index: `push`, `activate`, `activate_index`,
  `take`, `close`, `reorder`, `index_of`, `contains`.

### Relocation protocol

Moving a tab is `take()` from the source strip and `push()` into the destination.
`take` returns the `Surface` rather than dropping it, and every payload store is
keyed by `SurfaceId`, so the editor buffer or PTY session is re-parented, never
re-instantiated. That is the whole reason `SurfaceId` exists.

## Migration order

1. **Data core (done).** `surface.rs` with the types above and six tests covering:
   insert-after-active, focus-after-close, empty-strip invariants, relocation
   identity, reorder-focus, chooser rule.
2. **Bridge (done).** `impl From<&EditorTabChild> for SurfaceKind` and
   `Surface::from_editor_child`, reusing `EditorTabChild::id()` for identity, plus a
   test that every constructible variant maps to its kind and keeps its id. No
   behaviour change and no rendering change.
3. **Projection, not shadow state (revised).** The original plan was to keep a
   `TabStrip` field in sync with the legacy vectors. Rejected once the surface area
   was measured: `EditorTabData` is built at five struct-literal sites and
   `TerminalTabInfo` is mutated in four places, so a duplicated strip means a
   permanent desync risk for no benefit. Instead, build the strip on demand with
   `TabStrip::from_ordered(dock, surfaces, active)`: the legacy container stays the
   single source of truth and the strip is a view of it.

   Implemented as `EditorTabData::surface_strip()`, with a debug assertion in
   `editor_tab_header` that the strip's length and focus match the legacy children.
4. **Render from the strip.** Tab bars read `TabStrip` instead of per-dock vectors;
   `EditorTabChild` and `TerminalTabData` become payload lookups by `SurfaceId`.
   Docks gain a uniform drag payload.
5. **Retire the special case.** `PanelKind::Terminal` stops being a panel and becomes
   a `TabStrip` view; `+` behaviour comes from `Dock::opens_surface_chooser`. The
   bottom dock and rail terminal are then just strips in different regions.
   Status: both tab bars carry `SurfaceId` — the editor bar resolves children through
   `child_for_surface`, the terminal bar projects `TerminalTabInfo::surface_strip()`,
   each with debug assertions on order, length and focus.
   Blocked on Phase 4: `PanelKind` owns the render dispatch (`panel/view.rs:474`)
   and focus addressing (`Focus::Panel(PanelKind::Terminal)`, six sites), so the
   variant is removed when the dock can host a surface directly, not before.

## Invariants the tests pin down

- `push` inserts at `active + 1` and focuses the new tab (matches Lapce's terminal
  panel behaviour today).
- Closing the active tab focuses its neighbour; the active index never points past
  the end, and an empty strip reports index `0` with `active() == None`.
- `take` preserves id, kind and dirty state, so relocation is lossless.
- `reorder` keeps the previously focused surface focused.
- Only `Dock::Right` opens a chooser.

## Non-goals for Phase 2

- Generalising the editor **split** grid (`EditorTabChild` inside a split); splits
  stay editor-only until after P4.
- Dock chrome (splitters, collapse, scope toggle) — that is P4.
- Persistence of strips — `db.rs` schema work is P3. Phase 2 keeps the existing
  `EditorTabInfo` serialisation untouched.
- Renaming the `Lapce*` identifiers; that rides along with this refactor rather than
  preceding it.

## Step 5 re-scoped (2026-10-31)

The point of step 5 was that a dock could host a terminal without the terminal being a
special panel. That is now true in behaviour: the terminal views are mounted once in the
workbench layer (`terminal_layer_content`), follow a placeholder reported by whichever
dock or the stage holds them, and move between the bottom dock, the right dock and the
stage without being rebuilt (palette commands and tab drag).

`PanelKind::Terminal` is deliberately kept as the terminal's placement, visibility and
focus record inside the existing panel system (saved panel order, picker icons, the
`Focus::Panel(..)` addressing at about 30 sites). Deleting it would be mechanical churn
with a real risk of breaking keyboard focus and persisted layouts, for no behaviour
change. Revisit only if the saved panel order is ever replaced by `DockSet`.
