# Layout: bottom dock scope without rebuilding terminals

Status: design, not implemented. Owner area: `lapce-app/src/app.rs` (`workbench`) and
`lapce-app/src/panel/view.rs` (`panel_container_view`).

## Problem

`BottomScope` (`surface.rs`) says whether the bottom dock spans the stage only or the stage
and the right dock. The layout must follow it. The obvious implementation, a
`dyn_container` that swaps between two workbench bodies, is ruled out: each swap rebuilds
the bottom panel, and `terminal_view.rs` disposes its scopes in `on_cleanup`, so the
terminals are torn down. Toggling the scope killed the app in testing.

**Rule:** a layout change must never rebuild a terminal view. The view tree is built once.
Only styles change.

## Design: one stable tree, style-driven

The tree never changes shape. Scope is a style input.

```
workbench (row)
├── left panel                      (unchanged)
├── stage column (column)
│   ├── main split                  (flex_grow 1)
│   └── bottom reserve              (height = bottom panel height; empty)
├── right column
│   └── right panel                 (margin_bottom = bottom height if StageAndRight)
└── bottom panel                    (absolute: bottom 0; left 0;
                                     right = 0 if StageAndRight, else right column width)
```

- The bottom panel is always the same node. It is `absolute`, anchored to the bottom of the
  workbench. Its right edge is the workbench edge under `StageAndRight`, and the right
  column's left edge under `StageOnly`.
- The bottom reserve keeps the main split from running under the panel. It has the same
  height as the bottom panel, so the split's size is unchanged by the scope.
- In `StageAndRight` the right column's panel gets `margin_bottom` equal to the bottom
  height, so it stops above the panel. In `StageOnly` the margin is zero and the right
  panel runs the full height, as today.

Only three style inputs change on a toggle: the bottom panel's right inset, the right
panel's bottom margin, and nothing else. No view is created or disposed.

## Sizing

- The bottom panel's height still comes from `panel.size` and its drag handle, unchanged.
  The reserve reads the same signal, so the two always agree.
- The right column's width is measured with `on_resize` into a signal, so the bottom
  panel's inset under `StageOnly` follows a resized right dock.
- `StageOnly` must match today's layout exactly, so the existing screen is the reference.

## Collapsed dock

The bottom dock does not collapse to zero height. `panel::data::bottom_reserved_height` reserves
`BOTTOM_STRIP_HEIGHT` (26 px) whenever the container is hidden — a maximized flag left behind by
the collapse does not reserve the window — and the stage reserve and the right column both follow
that number, so the strip never covers the terminal above it. `app.rs::bottom_strip` draws the
strip in that band: the panel background, a top border, and a terminal button in its right corner
that runs `toggle_container_visual(Bottom)` — the same toggle as `Ctrl+J` and the double click on
the top edge, so the dock returns with its panels, its tabs and its stored height. Not observed in
a running window.

## Why not the alternatives

| Option | Verdict |
| --- | --- |
| `dyn_container` over the whole body | Rejected. Rebuilds terminals, the crash. |
| Two prebuilt trees, swapped by `dyn_container` | Rejected. Same rebuild, plus duplicate views. |
| Move the bottom panel between parents | Rejected. Re-parenting rebuilds the view. |
| One tree, styles only (this design) | Chosen. No view changes on toggle. |

## Risks

- Absolute positioning takes the bottom panel out of normal flow. Hit testing and the
  drop targets in `panel_container_view` must still work. Check the drag-to-dock zones.
- The bottom reserve must track the panel height exactly, or the split and panel overlap.
  Test drag-resize of the bottom panel in both scopes.
- The right panel's `margin_bottom` must not make a hidden right panel reserve space.
  Under `StageAndRight` with the right panel hidden, the bottom should still span the
  full width, which is the reason for the right inset rule above.

## Verification

1. Toggle the scope in both directions with the terminal running. The process ID and the
   scrollback must not change (check with `Get-Process` and the terminal's output).
2. Resize the bottom panel in each scope. The main split and the bottom must never overlap.
3. Show the right dock and check that the right panel stops above the bottom only under
   `StageAndRight`.
4. `cargo test -p lapce-app --lib` stays green.

## Open questions

- Default scope for a new workspace. `DockSet` defaults to `StageAndRight` (the roadmap),
  which changes what users see today. Confirm before shipping.
- Whether a bottom panel that spans under the right dock should drop its right-dock drop
  zone, so a dragged tab cannot land in a region that is covered.
