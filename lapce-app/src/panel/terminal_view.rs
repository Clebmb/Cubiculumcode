use std::rc::Rc;

use floem::{
    View, ViewId,
    action::show_context_menu,
    event::{Event, EventListener, EventPropagation},
    kurbo::{Rect, Size},
    menu::{Menu, MenuItem},
    reactive::{
        RwSignal, SignalGet, SignalUpdate, SignalWith, create_memo, create_rw_signal,
    },
    style::CursorStyle,
    views::{
        Decorators, container, dyn_stack, empty, label,
        scroll::{Thickness, VerticalScrollAsHorizontal, scroll},
        stack, svg,
    },
};
use lapce_rpc::terminal::TermId;

use super::data::PanelData;
use super::kind::PanelKind;
use crate::{
    app::clickable_icon,
    command::InternalCommand,
    config::{LapceConfig, color::LapceColor, icon::Icons},
    debug::RunDebugMode,
    id::TerminalTabId,
    listener::Listener,
    project::WorkspaceId,
    terminal::{
        data::TerminalStatus,
        panel::{TerminalPanelData, TerminalTabInfo},
        tab::{SplitAxis, TerminalTabData},
        view::terminal_view,
    },
    window_tab::{DragContent, Focus, WindowTabData},
};

use crate::surface::{Dock, SurfaceId};

/// Which tabs one terminal group renders.
///
/// A group is the tabs one zone holds, never a second copy of them: with
/// `[terminal] docked-groups` off there is a single group showing every tab, exactly as
/// before the setting existed. With it on, every leaf of the workspace's zone tree draws a
/// group of its own and the right dock keeps one, so no tab can fall out of all of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TerminalGroup {
    /// Every tab of the panel, whatever zone holds it: the projection while grouping is
    /// off, and the whole list a non-grouped render shows.
    All,
    /// One leaf of the zone tree: a row, a column, or a cell between them.
    Zone(crate::terminal::zones::ZoneId),
    /// The right dock's group, which is a reserved slice of the dock rather than a leaf.
    Right,
}

/// The tabs one group renders, plus the focused tab within that list.
#[derive(Clone)]
struct GroupTabs {
    window_tab_data: Rc<WindowTabData>,
    terminal: TerminalPanelData,
    workspace: Option<WorkspaceId>,
    group: TerminalGroup,
}

impl GroupTabs {
    fn get(&self) -> (im::Vector<(RwSignal<usize>, TerminalTabData)>, usize) {
        group_tabs(
            &self.window_tab_data,
            &self.terminal,
            self.workspace,
            self.group,
        )
    }
}

/// Whether a dock renders a terminal group of its own.
///
/// The dock the terminal panel occupies always does, and so does every dock in `hosted` —
/// the docks that reserve space for a group of their own (`WindowTabData::hosted_terminal_docks`:
/// the stage, and the right dock while it is shown). A dock with no placeholder — the rail,
/// or the right dock while it is collapsed — does not: a record that still names one renders
/// in the panel's group rather than hiding its terminal.
fn renders_group(dock: Dock, panel_dock: Dock, hosted: &[Dock]) -> bool {
    dock == panel_dock || hosted.contains(&dock)
}

/// Indices of the tabs a group keeps, plus the focused index within that result.
///
/// Pure so the partition is testable without a window: `docks` is one recorded dock per
/// panel tab, in panel order (`None` for a tab the workspace has not recorded), and
/// `active` is the panel's focused tab.
///
/// Membership comes from the dock record, not from a strip list: `DockSet` is the single
/// answer to "which dock holds this tab" (`docs/terminal-groups.md`, step 1), and a group
/// is a projection of the panel's tab list onto it.
///
/// `grouped` is `[terminal] docked-groups`. With it off only the panel's group renders;
/// every other group renders nothing even though it stays mounted. That part is not
/// cosmetic: those bars are always in the view tree, so a stage group that listed every
/// tab would mount a second `TerminalView` for it — two views on one `TermId`, each of
/// them closing the shell on drop. The same holds while the panel itself sits in the
/// stage, where its own group already owns every tab.
fn group_indices(
    groups: &[TerminalGroup],
    group: TerminalGroup,
    active: usize,
) -> (Vec<usize>, usize) {
    let kept: Vec<usize> = (0..groups.len())
        .filter(|index| groups[*index] == group)
        .collect();
    let focused = kept.iter().position(|i| *i == active).unwrap_or(0);
    (kept, focused)
}

/// The rectangle a group's tabs occupy: its dock placeholder minus the bar on top.
///
/// Pure so the placement is testable without a window. A slot that has not been measured
/// yet, or one shorter than its bar, yields an empty rectangle, which hides the content
/// instead of drawing it over the bar.
fn content_rect(slot: Rect, bar_height: f64) -> Rect {
    let bar_height = bar_height.max(0.0);
    let height = (slot.height() - bar_height).max(0.0);
    Rect::from_origin_size((slot.x0, slot.y0 + bar_height), (slot.width(), height))
}

/// Which group a tab belongs to, by the dock its record names.
///
/// Pure for the same reason. Grouping off means one group, the panel's; so does the panel
/// sitting in the stage, where `sync_terminal_dock` records every tab and the stage bar is
/// hidden as a duplicate. A record naming a dock that reserves a group (a `hosted` dock:
/// the stage, the right dock while it is shown) joins that group; anything else — the rail,
/// a closed right dock — lands in the panel's group, which is the one that always renders.
fn group_for(
    zone: Option<crate::terminal::zones::ZoneId>,
    tab_dock: Option<Dock>,
    grouped: bool,
    panel_dock: Dock,
    hosted: &[Dock],
    layout: &crate::terminal::zones::ZoneLayout,
) -> TerminalGroup {
    if !grouped {
        return TerminalGroup::All;
    }
    let leaves = layout.leaves();
    // A tab that was placed in a zone draws there, whatever dock recorded it. A zone the
    // tree no longer has falls through, so a stale placement cannot hide a terminal.
    if let Some(zone) = zone {
        if leaves.contains(&zone) {
            return TerminalGroup::Zone(zone);
        }
    }
    // The row a dock projects onto while no zone is recorded: the stage is the first row
    // and every other dock the second, which is what `default_rows` cut.
    let row = |dock: Dock| match dock {
        Dock::Stage => leaves.first().copied(),
        _ => leaves.get(1).copied().or_else(|| leaves.first().copied()),
    };
    if panel_dock == Dock::Right {
        return TerminalGroup::Right;
    }
    // In the stage the panel's own group already owns every tab, so the other bars stay
    // empty instead of mounting a second view of the same terminal.
    if panel_dock == Dock::Stage {
        return leaves
            .first()
            .copied()
            .map(TerminalGroup::Zone)
            .unwrap_or(TerminalGroup::All);
    }
    match tab_dock {
        Some(Dock::Right) if hosted.contains(&Dock::Right) => TerminalGroup::Right,
        Some(dock) => row(dock)
            .map(TerminalGroup::Zone)
            .unwrap_or(TerminalGroup::All),
        None => row(panel_dock)
            .map(TerminalGroup::Zone)
            .unwrap_or(TerminalGroup::All),
    }
}

/// The zone each of `ids` was placed in, in the order given.
///
/// A tab with no zone falls back to the row its dock projects onto (`group_for`), which is
/// what every tab saved before zones carries.
fn recorded_zones(
    window_tab_data: &WindowTabData,
    workspace: Option<WorkspaceId>,
    ids: &[SurfaceId],
) -> Vec<Option<crate::terminal::zones::ZoneId>> {
    match workspace {
        Some(workspace) => window_tab_data.workspaces.with(|set| {
            set.get(workspace)
                .map(|workspace| {
                    let docks = workspace.docks();
                    ids.iter().map(|id| docks.zone_of(*id)).collect()
                })
                .unwrap_or_else(|| vec![None; ids.len()])
        }),
        None => vec![None; ids.len()],
    }
}

/// The dock each of `ids` is recorded in, in the order given.
///
/// One read of the workspace's `DockSet`, so a projection asks the model once per tab list
/// rather than once per tab.
fn recorded_docks(
    window_tab_data: &WindowTabData,
    workspace: Option<WorkspaceId>,
    ids: &[SurfaceId],
) -> Vec<Option<Dock>> {
    match workspace {
        Some(workspace) => window_tab_data.workspaces.with(|set| {
            set.get(workspace)
                .map(|workspace| {
                    let docks = workspace.docks();
                    ids.iter().map(|id| docks.dock_of(*id)).collect()
                })
                .unwrap_or_else(|| vec![None; ids.len()])
        }),
        None => vec![None; ids.len()],
    }
}

/// The window rectangle a group's bar and content are placed in.
///
/// The zone tree owns the terminal area now: `zones::zone_rects` cuts its leaves out of the
/// two bands the terminal already has, so the default two rows draw exactly where they did
/// while a split inside a row subdivides that row's band. A group takes the leaf of the row
/// it belongs to -- leaf 0 is the stage's row and leaf 1 the bottom row until a tab records
/// its zone instead of its dock -- and the right dock's group keeps its own reserved slice.
fn slot_for(panel: &PanelData, group: TerminalGroup) -> Rect {
    let layout = panel.terminal_zones.get();
    let leaves = layout.leaves();
    let rects = crate::terminal::zones::zone_rects(
        &layout,
        panel.terminal_stage_slot.get(),
        panel.terminal_slot.get(),
    );
    let leaf_slot = |zone: crate::terminal::zones::ZoneId| {
        leaves
            .iter()
            .position(|leaf| *leaf == zone)
            .and_then(|index| rects.get(index).copied())
            .unwrap_or(Rect::ZERO)
    };
    match group {
        TerminalGroup::Right => panel.terminal_right_slot.get(),
        TerminalGroup::Zone(zone) => leaf_slot(zone),
        // Grouping off: one group, in the row the panel's dock projects onto.
        TerminalGroup::All => {
            let zone = if panel.terminal_dock(true) == Dock::Stage {
                leaves.first().copied()
            } else {
                leaves.get(1).copied().or_else(|| leaves.first().copied())
            };
            zone.map(leaf_slot).unwrap_or(Rect::ZERO)
        }
    }
}

/// The zone the panel's own dock draws, if the tree has one.
fn panel_row_zone(panel: &PanelData) -> Option<crate::terminal::zones::ZoneId> {
    let leaves = panel.terminal_zones.get().leaves();
    match panel.terminal_dock(true) {
        Dock::Stage => leaves.first().copied(),
        Dock::Right => None,
        _ => leaves.get(1).copied().or_else(|| leaves.first().copied()),
    }
}

/// Whether `group` is the one the panel itself occupies, which is the group that also
/// renders while it is empty: its bar carries the `+` that opens a terminal.
fn is_panel_group(panel: &PanelData, group: TerminalGroup) -> bool {
    match group {
        TerminalGroup::All => true,
        TerminalGroup::Right => panel.terminal_dock(true) == Dock::Right,
        TerminalGroup::Zone(zone) => panel_row_zone(panel) == Some(zone),
    }
}

/// The signal a group's bar publishes its measured height into.
///
/// One per group, because the bars sit at different rectangles: a tab's content starts
/// below its own group's bar, not below whichever bar was measured last.
fn group_bar_height(panel: &PanelData, group: TerminalGroup) -> f32 {
    panel
        .terminal_zone_bar_heights
        .with(|heights| heights.get(&group).copied().unwrap_or(0.0))
}

/// Whether a single tab may be re-docked onto `target`.
///
/// Only a dock that renders a group of its own takes a lone tab: one with a placeholder,
/// which is the dock the panel occupies plus every hosted dock (`hosted_terminal_docks`).
/// Every other dock has nowhere to draw the group, so recording the move there would leave
/// a strip naming a group that is never drawn.
pub(crate) fn tab_dock_accepted(target: Dock, panel_dock: Dock, hosted: &[Dock]) -> bool {
    renders_group(target, panel_dock, hosted)
}

/// The group one tab belongs to, read reactively from the same inputs as `group_tabs`.
fn tab_group(
    window_tab_data: &WindowTabData,
    workspace: Option<WorkspaceId>,
    tab: &TerminalTabData,
) -> TerminalGroup {
    let grouped = window_tab_data.common.config.get().terminal.docked_groups;
    let panel_dock = window_tab_data.panel.terminal_dock(true);
    let hosted = window_tab_data.hosted_terminal_docks();
    let id = TerminalTabInfo::surface_id(tab);
    let dock = recorded_docks(window_tab_data, workspace, &[id])
        .first()
        .copied()
        .flatten();
    let zone = recorded_zones(window_tab_data, workspace, &[id])
        .first()
        .copied()
        .flatten();
    let layout = window_tab_data.panel.terminal_zones.get();
    group_for(zone, dock, grouped, panel_dock, &hosted, &layout)
}

/// The tab a group shows, by identity. `None` when the group holds no tabs.
fn group_active_tab_id(
    window_tab_data: &WindowTabData,
    terminal: &TerminalPanelData,
    workspace: Option<WorkspaceId>,
    group: TerminalGroup,
) -> Option<TerminalTabId> {
    let (tabs, active) = group_tabs(window_tab_data, terminal, workspace, group);
    tabs.get(active).map(|(_, tab)| tab.terminal_tab_id)
}

/// Project one layer's tabs out of the panel's tab list.
///
/// `tab_info` stays authoritative for content and focus; the workspace's dock record
/// decides which tabs belong to the stage group (`docs/terminal-groups.md`, step 1). The
/// panel's group keeps everything else, so a tab whose dock record is stale still renders.
/// With the setting off, the panel's group is the whole list — the behaviour before it
/// existed.
fn group_tabs(
    window_tab_data: &WindowTabData,
    terminal: &TerminalPanelData,
    workspace: Option<WorkspaceId>,
    group: TerminalGroup,
) -> (im::Vector<(RwSignal<usize>, TerminalTabData)>, usize) {
    // Tracked on purpose: this projection is read from a memo and from the tab strip's
    // render closure, so flipping `[terminal] docked-groups` at runtime (or moving the
    // panel into the stage) has to re-partition the layers by itself instead of waiting
    // for an unrelated signal to change.
    let docked = window_tab_data
        .common
        .config
        .get()
        .terminal
        .docked_groups;
    if group == TerminalGroup::All {
        return terminal.tab_info.with(|info| (info.tabs.clone(), info.active));
    }

    // Tracked for the same reason as the setting: moving the panel between docks
    // re-partitions the groups, and both bars read this.
    let panel_dock = window_tab_data.panel.terminal_dock(true);
    let hosted = window_tab_data.hosted_terminal_docks();

    terminal.tab_info.with(|info| {
        let ids: Vec<SurfaceId> = info
            .tabs
            .iter()
            .map(|(_, tab)| TerminalTabInfo::surface_id(tab))
            .collect();
        let docks = recorded_docks(window_tab_data, workspace, &ids);
        let zones = recorded_zones(window_tab_data, workspace, &ids);
        let layout = window_tab_data.panel.terminal_zones.get();
        let groups: Vec<TerminalGroup> = (0..ids.len())
            .map(|index| {
                group_for(
                    zones.get(index).copied().flatten(),
                    docks.get(index).copied().flatten(),
                    docked,
                    panel_dock,
                    &hosted,
                    &layout,
                )
            })
            .collect();
        let (kept, active) = group_indices(&groups, group, info.active);
        let tabs: im::Vector<(RwSignal<usize>, TerminalTabData)> = kept
            .iter()
            .filter_map(|index| info.tabs.get(*index).cloned())
            .collect();
        (tabs, active)
    })
}

/// One terminal panel per workspace, all mounted, only the active one visible.
///
/// Every tab is mounted exactly once, inside `terminal_tab_views`. `dyn_stack` keeps the
/// view for an unchanged key, so a workspace switch is a style change and never rebuilds a
/// terminal view (`TerminalView::drop` closes the PTY).
pub fn terminal_panel(window_tab_data: Rc<WindowTabData>) -> impl View {
    let terminals = window_tab_data.terminals;
    let workspaces = window_tab_data.workspaces;

    dyn_stack(
        move || {
            terminals.with(|panels| {
                let mut entries = panels
                    .iter()
                    .map(|(workspace, panel)| (Some(workspace), panel.clone()))
                    .collect::<Vec<_>>();
                entries.push((None, panels.window().clone()));
                entries
            })
        },
        |(workspace, _)| *workspace,
        move |(workspace, terminal)| {
            let window_tab_data = window_tab_data.clone();
            terminal_panel_data_view(window_tab_data, terminal, workspace).style(
                move |s| {
                    let active = workspaces.with(|set| set.active_id());
                    let visible = match workspace {
                        Some(workspace) => active == Some(workspace),
                        None => active.is_none(),
                    };
                    s.apply_if(!visible, |s| s.hide())
                },
            )
        },
    )
    .style(|s| s.size_pct(100.0, 100.0))
    .debug_name("Terminal Panel")
}

fn terminal_panel_data_view(
    window_tab_data: Rc<WindowTabData>,
    terminal: TerminalPanelData,
    workspace: Option<WorkspaceId>,
) -> impl View {
    let focus = window_tab_data.common.focus;
    let divider_drag = create_rw_signal(None::<DividerDrag>);
    // One bar per zone the tree draws, plus the right dock's own group, and one tab stack:
    // a tab that changes zones is the same view at a different rectangle, so the crossing
    // cannot drop its PTY. The bars come from the tree, so a split adds one and a collapse
    // removes it, and a zone with no tabs keeps its bar hidden.
    let bar_window_tab_data = window_tab_data.clone();
    let bar_terminal = terminal.clone();
    let groups = {
        let window_tab_data = window_tab_data.clone();
        create_memo(move |_| {
            if !window_tab_data.common.config.get().terminal.docked_groups {
                return vec![TerminalGroup::All];
            }
            let layout = window_tab_data.panel.terminal_zones.get();
            let mut groups: Vec<TerminalGroup> = layout
                .leaves()
                .into_iter()
                .map(TerminalGroup::Zone)
                .collect();
            if window_tab_data
                .hosted_terminal_docks()
                .contains(&Dock::Right)
            {
                groups.push(TerminalGroup::Right);
            }
            if groups.is_empty() {
                groups.push(TerminalGroup::All);
            }
            groups
        })
    };
    stack((
        dyn_stack(
            move || groups.get(),
            |group| *group,
            move |group| {
                terminal_group_bar(
                    bar_window_tab_data.clone(),
                    bar_terminal.clone(),
                    workspace,
                    group,
                )
            },
        ),
        terminal_tab_views(window_tab_data.clone(), terminal, workspace),
        // The boundaries a drop created, and the layer that follows a drag of one.
        terminal_dividers(
            window_tab_data.panel.clone(),
            divider_drag,
            window_tab_data.common.config,
        ),
        terminal_divider_drag(
            window_tab_data.clone(),
            window_tab_data.panel.clone(),
            divider_drag,
        ),
        // The full-height column targets: a strip on each edge of the area.
        stack((
            area_strip(window_tab_data.clone(), true),
            area_strip(window_tab_data, false),
        )),
    ))
    .on_event_cont(EventListener::PointerDown, move |_| {
        if focus.get_untracked() != Focus::Panel(PanelKind::Terminal) {
            focus.set(Focus::Panel(PanelKind::Terminal));
        }
    })
    .style(|s| s.absolute().size_pct(100.0, 100.0).pointer_events_none())
    .debug_name("Terminal Panel")
}

/// The tab bar of one terminal group, placed over the dock rectangle it belongs to.
///
/// The bar is the only part of a group that is built per group; the tabs' views stay in
/// one stack (`terminal_tab_views`). Its measured height is published so the content below
/// it starts where the bar ends.
fn terminal_group_bar(
    window_tab_data: Rc<WindowTabData>,
    terminal: TerminalPanelData,
    workspace: Option<WorkspaceId>,
    group: TerminalGroup,
) -> impl View {
    let panel = window_tab_data.panel.clone();
    let origin = panel.workbench_origin;
    let heights = panel.terminal_zone_bar_heights;
    // Only a drop on the bar's outer band splits its zone; the width is what that band is a
    // share of.
    let bar_width = create_rw_signal(0.0_f64);
    let has_tabs = {
        let group_tabs = GroupTabs {
            window_tab_data: window_tab_data.clone(),
            terminal: terminal.clone(),
            workspace,
            group,
        };
        create_memo(move |_| !group_tabs.get().0.is_empty())
    };

    // A tab dropped anywhere on a group's bar that is not one of its tabs joins the group:
    // the bar names the zone, and the dock that zone's row projects onto takes the tab. A
    // drop on a tab is handled by the tab (a reorder), which is why this runs on the bar's
    // background rather than replacing that handler.
    let join_data = window_tab_data.clone();
    let join_panel = panel.clone();
    container(terminal_tab_header(
        window_tab_data,
        terminal,
        workspace,
        group,
    ))
    .on_event(EventListener::Drop, move |event| {
        let Some(DragContent::Surface(from)) = join_data.common.dragging.get_untracked()
        else {
            return EventPropagation::Continue;
        };
        // A leaf's bar is split by a drop on its outer band and joined by one in the
        // middle; the right dock's group is not a leaf, so a drop there always joins.
        if let TerminalGroup::Zone(zone) = group {
            let width = bar_width.get_untracked();
            let x = match event {
                Event::PointerMove(pointer_event) => pointer_event.pos.x,
                _ => width / 2.0,
            };
            if width > 1.0 {
                let rect = Rect::from_origin_size((0.0, 0.0), (width, 1.0));
                if let crate::terminal::zones::ZoneDrop::Split { zone, side } =
                    crate::terminal::zones::zone_drop(rect, zone, floem::kurbo::Point::new(x, 0.0))
                {
                    return if join_data.split_terminal_zone(from, zone, side) {
                        EventPropagation::Stop
                    } else {
                        EventPropagation::Continue
                    };
                }
            }
        }
        match dock_of_group(&join_panel, group) {
            Some(dock) if join_data.move_terminal_tab_to_dock(from, dock) => {
                EventPropagation::Stop
            }
            _ => EventPropagation::Continue,
        }
    })
    .on_resize(move |rect| {
        let height = rect.size().height as f32;
        if bar_width.get_untracked() != rect.size().width {
            bar_width.set(rect.size().width);
        }
        heights.update(|heights| {
            if heights.get(&group).copied() != Some(height) {
                heights.insert(group, height);
            }
        });
    })
    .style(move |s| {
        let slot = slot_for(&panel, group);
        let origin = origin.get();
        // A zone with no tabs stays hidden so an empty group draws nothing. The group the
        // panel itself occupies also shows empty: its bar carries the `+`.
        let shown = has_tabs.get() || is_panel_group(&panel, group);
        s.absolute()
            .inset_left((slot.x0 - origin.x) as f32)
            .inset_top((slot.y0 - origin.y) as f32)
            .width(slot.width() as f32)
            .pointer_events_auto()
            .apply_if(!shown || slot.width() < 1.0, |s| s.hide())
    })
}

/// How wide the strip on each edge of the terminal area is.
const AREA_EDGE_WIDTH: f32 = 18.0;

/// A boundary being dragged: which split it is, and the space it divides.
#[derive(Clone, Debug, PartialEq)]
struct DividerDrag {
    path: Vec<bool>,
    extent: Rect,
    axis: crate::terminal::zones::SplitAxis,
}

/// The tree's own boundaries, each a grab bar over the line it draws.
///
/// The default rows are not here: their boundary is the bottom dock's divider, which the
/// dock already owns. These are the splits a drop made.
fn terminal_dividers(
    panel: PanelData,
    divider_drag: RwSignal<Option<DividerDrag>>,
    config: floem::reactive::ReadSignal<std::sync::Arc<LapceConfig>>,
) -> impl View {
    let origin = panel.workbench_origin;
    let zones = panel.terminal_zones;
    dyn_stack(
        move || {
            zones.get().dividers(
                panel.terminal_stage_slot.get(),
                panel.terminal_slot.get(),
            )
        },
        |divider| divider.path.clone(),
        move |divider| {
            let drag = divider_drag;
            let start = divider.clone();
            container(empty())
                .on_event(EventListener::PointerDown, move |_| {
                    drag.set(Some(DividerDrag {
                        path: start.path.clone(),
                        extent: start.extent,
                        axis: start.axis,
                    }));
                    EventPropagation::Stop
                })
                .style(move |s| {
                    let origin = origin.get();
                    let rect = divider.rect;
                    s.absolute()
                        .inset_left((rect.x0 - origin.x) as f32)
                        .inset_top((rect.y0 - origin.y) as f32)
                        .width(rect.width() as f32)
                        .height(rect.height() as f32)
                        .background(config.get().color(LapceColor::LAPCE_BORDER))
                        .pointer_events_auto()
                })
        },
    )
}

/// Follows a divider drag across the whole area, and ends it.
///
/// A full-area layer while a boundary is being dragged is what lets the pointer leave the
/// few pixels of the grab bar and keep moving the split.
fn terminal_divider_drag(
    window_tab_data: Rc<WindowTabData>,
    panel: PanelData,
    divider_drag: RwSignal<Option<DividerDrag>>,
) -> impl View {
    let origin = panel.workbench_origin;
    let zones = panel.terminal_zones;
    container(empty())
        .on_event(EventListener::PointerMove, move |event| {
            let Some(drag) = divider_drag.get() else {
                return EventPropagation::Continue;
            };
            let Event::PointerMove(pointer) = event else {
                return EventPropagation::Continue;
            };
            let origin = origin.get_untracked();
            let ratio = match drag.axis {
                crate::terminal::zones::SplitAxis::Columns => {
                    let x = origin.x + pointer.pos.x;
                    (x - drag.extent.x0) / drag.extent.width().max(1.0)
                }
                crate::terminal::zones::SplitAxis::Rows => {
                    let y = origin.y + pointer.pos.y;
                    (y - drag.extent.y0) / drag.extent.height().max(1.0)
                }
            };
            zones.update(|layout| {
                layout.set_ratio(&drag.path, ratio);
            });
            EventPropagation::Stop
        })
        .on_event(EventListener::PointerUp, move |_| {
            if divider_drag.get_untracked().is_some() {
                divider_drag.set(None);
                // The share lives in the layout signal, so the record is written when the
                // drag ends rather than on every pixel of it.
                window_tab_data.capture_active_layout();
            }
            EventPropagation::Continue
        })
        .style(move |s| {
            s.absolute()
                .size_pct(100.0, 100.0)
                .pointer_events_auto()
                .apply_if(divider_drag.get().is_none(), |s| s.hide())
        })
}

/// One edge of the terminal area, a full-height column target while a tab is dragged.
///
/// The area's own edges are the only place a column request can be read: a bar's edges
/// split its row, which is what a drop there means. The strip is hidden unless a tab drag
/// is in flight, so it cannot catch anything else.
fn area_strip(window_tab_data: Rc<WindowTabData>, left: bool) -> impl View {
    let drop_data = window_tab_data.clone();
    container(empty())
        .on_event(EventListener::Drop, move |_| {
            let Some(DragContent::Surface(from)) = drop_data.common.dragging.get_untracked()
            else {
                return EventPropagation::Continue;
            };
            let side = if left {
                crate::terminal::zones::SplitSide::Before
            } else {
                crate::terminal::zones::SplitSide::After
            };
            if drop_data.split_terminal_area(from, side) {
                EventPropagation::Stop
            } else {
                EventPropagation::Continue
            }
        })
        .style(move |s| {
            let dragging = window_tab_data
                .common
                .dragging
                .with(|dragging| matches!(dragging, Some(DragContent::Surface(_))));
            let s = s
                .absolute()
                .inset_top(0.0)
                .inset_bottom(0.0)
                .width(AREA_EDGE_WIDTH)
                .pointer_events_auto()
                .apply_if(!dragging, |s| s.hide());
            if left {
                s.inset_left(0.0)
            } else {
                s.inset_right(0.0)
            }
        })
}

/// The dock a group's `+` opens a terminal in.
///
/// A group that draws another dock's tabs opens its terminal in that dock, so the `+` on
/// the stage bar puts a tab in the stage row and the right dock's `+` puts one there. The
/// panel's own group, and `All` with grouping off, keep opening in the panel's dock.
fn dock_of_group(panel: &PanelData, group: TerminalGroup) -> Option<Dock> {
    match group {
        TerminalGroup::Right => Some(Dock::Right),
        TerminalGroup::Zone(zone) => match panel.terminal_zones.get().row_of(zone) {
            Some(0) => Some(Dock::Stage),
            Some(_) => Some(Dock::Bottom),
            None => None,
        },
        TerminalGroup::All => None,
    }
}

fn terminal_tab_header(
    window_tab_data: Rc<WindowTabData>,
    terminal: TerminalPanelData,
    workspace: Option<WorkspaceId>,
    group: TerminalGroup,
) -> impl View {
    let config = window_tab_data.common.config;
    let focus = window_tab_data.common.focus;
    let dragging = window_tab_data.common.dragging;
    let internal_command = terminal.common.internal_command;
    let group_tabs = GroupTabs {
        window_tab_data: window_tab_data.clone(),
        terminal: terminal.clone(),
        workspace,
        group,
    };
    let active_index = {
        let group_tabs = group_tabs.clone();
        create_memo(move |_| group_tabs.get().1)
    };
    let tab_info = terminal.tab_info;
    let header_width = create_rw_signal(0.0);
    let header_height = create_rw_signal(0.0);
    let icon_width = create_rw_signal(0.0);
    let scroll_size = create_rw_signal(Size::ZERO);
    let panel_close = window_tab_data.clone();
    let panel = window_tab_data.panel.clone();
    // The `+` reads the zone tree, and `panel` itself moves into the tab views below.
    let new_terminal_panel = panel.clone();

    stack((
        scroll(dyn_stack(
            {
                let group_tabs = group_tabs.clone();
                move || {
                    // Order and membership come from the group projection; `tab_info`
                    // stays authoritative for content and focus.
                    let (tabs, active) = group_tabs.get();
                    for (i, (index, _)) in tabs.iter().enumerate() {
                        if index.get_untracked() != i {
                            index.set(i);
                        }
                    }
                    debug_assert!(
                        tabs.is_empty() || active < tabs.len(),
                        "terminal group focus outside its tabs"
                    );
                    tabs.iter().cloned().collect::<Vec<_>>()
                }
            },
            |(_, tab): &(RwSignal<usize>, TerminalTabData)| tab.terminal_tab_id,
            move |(index, tab): (RwSignal<usize>, TerminalTabData)| {
                let terminal = terminal.clone();
                let local_terminal = terminal.clone();
                let panel_close = panel_close.clone();
                let terminal_tab_id = tab.terminal_tab_id;
                // The drag payload names the tab by surface, so it is read before `tab` is
                // moved into the title and status closures.
                let surface = TerminalTabInfo::surface_id(&tab);
                // Where a drop on this tab would put the dragged one: the near half inserts
                // before it, the far half after it. This is the editor tab bar's drop
                // indicator, applied to a terminal group.
                let drop_side: RwSignal<Option<bool>> = create_rw_signal(None);
                let tab_width = create_rw_signal(0.0);
                let reorder_data = panel_close.clone();

                let title = {
                    let tab = tab.clone();
                    move || {
                        let terminal = tab.active_terminal(true);
                        let run_debug = terminal.as_ref().map(|t| t.run_debug);
                        if let Some(run_debug) = run_debug {
                            if let Some(name) = run_debug.with(|run_debug| {
                                run_debug.as_ref().map(|r| r.config.name.clone())
                            }) {
                                return name;
                            }
                        }

                        let title = terminal.map(|t| t.title);
                        let title = title.map(|t| t.get());
                        title.unwrap_or_default()
                    }
                };

                let status = {
                    let tab = tab.clone();
                    create_memo(move |_| {
                        tab.active_terminal(true)
                            .map(|terminal| terminal.status.get())
                            .unwrap_or(TerminalStatus::Idle)
                    })
                };

                let svg_string = move || {
                    let terminal = tab.active_terminal(true);
                    let run_debug = terminal.as_ref().map(|t| t.run_debug);
                    if let Some(run_debug) = run_debug {
                        if let Some((mode, stopped)) = run_debug.with(|run_debug| {
                            run_debug.as_ref().map(|r| (r.mode, r.stopped))
                        }) {
                            let svg = match (mode, stopped) {
                                (RunDebugMode::Run, false) => Icons::START,
                                (RunDebugMode::Run, true) => Icons::RUN_ERRORS,
                                (RunDebugMode::Debug, false) => Icons::DEBUG,
                                (RunDebugMode::Debug, true) => {
                                    Icons::DEBUG_DISCONNECT
                                }
                            };
                            return svg;
                        }
                    }
                    Icons::TERMINAL
                };
                stack((
                    container({
                        stack((
                            container(
                                svg(move || config.get().ui_svg(svg_string()))
                                    .style(move |s| {
                                        let config = config.get();
                                        let size = config.ui.icon_size() as f32;
                                        s.size(size, size).color(
                                            config.color(
                                                LapceColor::LAPCE_ICON_ACTIVE,
                                            ),
                                        )
                                    }),
                            )
                            .style(|s| s.padding_horiz(10.0).padding_vert(12.0)),
                            label(title).style(|s| {
                                s.min_width(0.0)
                                    .flex_basis(0.0)
                                    .flex_grow(1.0f32)
                                    .text_ellipsis()
                                    .selectable(false)
                            }),
                            label(move || status.get().label())
                            .style(move |s| {
                                let status = status.get();
                                let color = match status {
                                    TerminalStatus::Waiting => config
                                        .get()
                                        .color(LapceColor::LAPCE_WARN),
                                    TerminalStatus::Exited => config
                                        .get()
                                        .color(LapceColor::LAPCE_ERROR),
                                    _ => config
                                        .get()
                                        .color(LapceColor::LAPCE_ICON_ACTIVE),
                                };
                                s.font_size(config.get().ui.font_size() as f32 * 0.55)
                                    .padding_horiz(4.0)
                                    .margin_horiz(4.0)
                                    .border(1.0)
                                    .border_color(color)
                                    .border_radius(3.0)
                                    .apply_if(status == TerminalStatus::Idle, |s| s.hide())
                                    .color(color)
                                    .selectable(false)
                            }),
                            clickable_icon(
                                || Icons::CLOSE,
                                move || {
                                    panel_close
                                        .close_terminal_tab(Some(terminal_tab_id));
                                },
                                || false,
                                || false,
                                || "Close",
                                config,
                            )
                            .style(|s| s.margin_horiz(6.0)),
                            empty().style(move |s| {
                                s.absolute()
                                    .width_full()
                                    .height(header_height.get() - 15.0)
                                    .border_right(1.0)
                                    .border_color(
                                        config.get().color(LapceColor::LAPCE_BORDER),
                                    )
                                    .pointer_events_none()
                            }),
                        ))
                        .style(move |s| {
                            s.items_center().width(200.0).border_color(
                                config.get().color(LapceColor::LAPCE_BORDER),
                            )
                        })
                    })
                    .style(|s| s.items_center()),
                    container({
                        label(|| "".to_string()).style(move |s| {
                            s.size_pct(100.0, 100.0)
                                .border_bottom(if active_index.get() == index.get() {
                                    2.0
                                } else {
                                    0.0
                                })
                                .border_color(config.get().color(
                                    if focus.get()
                                        == Focus::Panel(PanelKind::Terminal)
                                    {
                                        LapceColor::LAPCE_TAB_ACTIVE_UNDERLINE
                                    } else {
                                        LapceColor::LAPCE_TAB_INACTIVE_UNDERLINE
                                    },
                                ))
                        })
                    })
                    .style(|s| {
                        s.absolute()
                            .padding_horiz(3.0)
                            .size_pct(100.0, 100.0)
                            .pointer_events_none()
                    }),
                    empty().style(move |s| {
                        let side = drop_side.get();
                        s.absolute()
                            .width(3.0)
                            .height_full()
                            .apply_if(side.is_none(), |s| s.hide())
                            .inset_left(if side == Some(true) {
                                0.0
                            } else {
                                tab_width.get() - 3.0
                            })
                            .background(
                                config
                                    .get()
                                    .color(LapceColor::LAPCE_TAB_ACTIVE_UNDERLINE)
                                    .multiply_alpha(0.5),
                            )
                    }),
                ))
                .on_resize(move |rect| {
                    let width = rect.size().width;
                    if tab_width.get_untracked() != width {
                        tab_width.set(width);
                    }
                })
                .style(|s| s.cursor(CursorStyle::Pointer))
                .draggable()
                .on_event_stop(EventListener::DragStart, {
                    let terminal = terminal.clone();
                    let panel = panel.clone();
                    move |_| {
                        // With docked groups on and the panel in a real dock, a tab drags as
                        // its own surface: the drop re-docks that one tab and the grouped
                        // layer re-places its view, so the shell keeps running. With
                        // grouping off there is one group, where a single tab has nowhere
                        // to go, so the drag keeps the whole-panel payload and the sole-tab
                        // guard it had.
                        let grouped = config.get_untracked().terminal.docked_groups
                            && panel.terminal_dock(false) != Dock::Stage;
                        let single = terminal
                            .tab_info
                            .with_untracked(|info| info.tabs.len() <= 1);
                        let payload = if grouped {
                            Some(DragContent::Surface(surface))
                        } else {
                            single.then_some(DragContent::Panel(PanelKind::Terminal))
                        };
                        // Diagnosis for the right-dock drag that never starts (see
                        // STATUS "right-dock drags"): a start here with
                        // `already_dragging` set means an earlier drag never ended.
                        tracing::debug!(
                            "terminal-drag: DragStart tab={:?} surface={} tabs={} grouped={} payload={} already_dragging={}",
                            terminal_tab_id,
                            surface.raw(),
                            terminal.tab_info.with_untracked(|info| info.tabs.len()),
                            grouped,
                            if grouped { "surface" } else { "panel" },
                            dragging.get_untracked().is_some(),
                        );
                        dragging.set(payload);
                    }
                })
                .on_event_stop(EventListener::DragEnd, move |_| {
                    tracing::debug!("terminal-drag: DragEnd tab={:?}", terminal_tab_id);
                    dragging.set(None);
                })
                .on_event_cont(
                    EventListener::PointerDown,
                    move |_| {
                        tracing::debug!(
                            "terminal-drag: PointerDown tab={:?} index={} tabs={}",
                            terminal_tab_id,
                            index.get_untracked(),
                            tab_info.with_untracked(|info| info.tabs.len()),
                        );
                        // Focus follows the tab's identity, not its position in this
                        // group: a grouped list is a subset of the panel's tabs, so a
                        // local index would point at the wrong tab.
                        let target = tab_info.with_untracked(|info| {
                            info.tabs.iter().position(|(_, tab)| {
                                tab.terminal_tab_id == terminal_tab_id
                            })
                        });
                        if let Some(target) = target {
                            if tab_info.with_untracked(|info| info.active) != target {
                                tab_info.update(|info| info.active = target);
                                local_terminal.update_debug_active_term();
                            }
                        }
                    },
                )
                .on_event_stop(EventListener::DragOver, move |event| {
                    // Only a tab payload reorders a bar; a panel or a file tab passes through
                    // to the dock's drop zone underneath.
                    let is_tab = dragging.with_untracked(|dragging| {
                        matches!(dragging, Some(DragContent::Surface(_)))
                    });
                    if !is_tab {
                        return;
                    }
                    if let Event::PointerMove(pointer_event) = event {
                        let left = pointer_event.pos.x < tab_width.get_untracked() / 2.0;
                        if drop_side.get_untracked() != Some(left) {
                            drop_side.set(Some(left));
                        }
                    }
                })
                .on_event(EventListener::Drop, move |event| {
                    let Some(DragContent::Surface(from)) = dragging.get_untracked()
                    else {
                        return EventPropagation::Continue;
                    };
                    drop_side.set(None);
                    let Event::PointerUp(pointer_event) = event else {
                        return EventPropagation::Continue;
                    };
                    let after = pointer_event.pos.x >= tab_width.get_untracked() / 2.0;
                    // A tab from another group is refused here, so the dock's drop zone can
                    // move it to this dock; the same bar means a reorder, and the shell
                    // keeps running.
                    if reorder_data.reorder_terminal_tab(from, surface, after) {
                        EventPropagation::Stop
                    } else {
                        EventPropagation::Continue
                    }
                })
                .on_event_stop(EventListener::DragLeave, move |_| {
                    drop_side.set(None);
                })
            },
        ))
        .on_resize(move |rect| {
            if rect.size() != scroll_size.get_untracked() {
                scroll_size.set(rect.size());
            }
        })
        .style(move |s| {
            let header_width = header_width.get();
            let icon_width = icon_width.get();
            s.set(VerticalScrollAsHorizontal, true)
                .absolute()
                .max_width(header_width - icon_width)
                .set(Thickness, 3)
        }),
        empty().style(move |s| {
            let size = scroll_size.get();
            s.size(size.width, size.height).pointer_events_none()
        }),
        container(clickable_icon(
            || Icons::ADD,
            move || {
                // Roadmap invariant 3: a dock's `+` opens a terminal in the workspace it
                // sits in. This used to create a whole new workspace, which swapped the
                // dock out from under the button. The dock it names is the one this bar
                // draws, so the `+` on the stage row opens a terminal in the stage row.
                let profile = config.get_untracked().terminal.get_default_profile();
                match dock_of_group(&new_terminal_panel, group) {
                    Some(dock) => internal_command
                        .send(InternalCommand::NewTerminalInDock { profile, dock }),
                    None => {
                        internal_command.send(InternalCommand::NewTerminal { profile })
                    }
                }
            },
            || false,
            || false,
            || "New Terminal",
            config,
        ))
        .on_resize(move |rect| {
            let width = rect.size().width;
            if icon_width.get_untracked() != width {
                icon_width.set(width);
            }
        })
        .style(|s| s.padding_horiz(10)),
    ))
    .on_resize(move |rect| {
        let size = rect.size();
        if header_width.get_untracked() != size.width {
            header_width.set(size.width);
        }
        if header_height.get_untracked() != size.height {
            header_height.set(size.height);
        }
    })
    .on_double_click(move |_| {
        window_tab_data
            .panel
            .toggle_maximize(&crate::panel::kind::PanelKind::Terminal);
        EventPropagation::Stop
    })
    .style(move |s| {
        let config = config.get();
        s.width_pct(100.0)
            .items_center()
            .border_bottom(1.0)
            .border_color(config.color(LapceColor::LAPCE_BORDER))
    })
}

fn terminal_tab_split(
    terminal_panel_data: TerminalPanelData,
    terminal_tab_data: TerminalTabData,
    tab_index: usize,
) -> impl View {
    let config = terminal_panel_data.common.config;
    let internal_command = terminal_panel_data.common.internal_command;
    let workspace = terminal_panel_data.workspace.clone();
    let active = terminal_tab_data.active;
    let terminal_tab_scope = terminal_tab_data.scope;
    let split_axis = terminal_tab_data.split_axis;
    dyn_stack(
        move || {
            let terminals = terminal_tab_data.terminals.get();
            for (i, (index, _)) in terminals.iter().enumerate() {
                if index.get_untracked() != i {
                    index.set(i);
                }
            }
            terminals
        },
        |(_, terminal)| terminal.term_id,
        move |(index, terminal)| {
            let terminal_panel_data = terminal_panel_data.clone();
            let terminal_scope = terminal.scope;
            container({
                let terminal_view = terminal_view(
                    terminal.term_id,
                    terminal.raw.read_only(),
                    terminal.mode.read_only(),
                    terminal.run_debug.read_only(),
                    terminal_panel_data,
                    terminal.launch_error,
                    terminal.search_anchor.read_only(),
                    internal_command,
                    workspace.clone(),
                    terminal.current_dir.read_only(),
                );
                let view_id = terminal_view.id();
                let have_task = terminal.run_debug.get_untracked().is_some();
                terminal_view
                    .on_event_cont(EventListener::PointerDown, move |_| {
                        active.set(index.get_untracked());
                    })
                    .on_secondary_click_stop(move |_| {
                        if have_task {
                            tab_secondary_click(
                                internal_command,
                                view_id,
                                tab_index,
                                index.get_untracked(),
                                terminal.term_id,
                            );
                        }
                    })
                    .on_event(EventListener::PointerWheel, move |event| {
                        if let Event::PointerWheel(pointer_event) = event {
                            terminal.clone().wheel_scroll(pointer_event.delta.y);
                            EventPropagation::Stop
                        } else {
                            EventPropagation::Continue
                        }
                    })
                    .on_cleanup(move || {
                        terminal_scope.dispose();
                    })
                    .style(|s| s.size_pct(100.0, 100.0))
            })
            .style(move |s| {
                let axis = split_axis.get();
                s.flex_grow(1.0f32)
                    .flex_basis(0.0)
                    .min_width(0.0)
                    .min_height(0.0)
                    .padding_horiz(10.0)
                    .apply_if(index.get() > 0, |s| {
                        let s = if axis == SplitAxis::Column {
                            s.border_top(1.0)
                        } else {
                            s.border_left(1.0)
                        };
                        s.border_color(config.get().color(LapceColor::LAPCE_BORDER))
                    })
            })
        },
    )
    .on_cleanup(move || {
        terminal_tab_scope.dispose();
    })
    .style(move |s| {
        let s = s.size_pct(100.0, 100.0);
        if split_axis.get() == SplitAxis::Column {
            s.flex_col()
        } else {
            s.flex_row()
        }
    })
}

/// Every tab of the panel, mounted once, each placed at its group's content rectangle.
///
/// This replaces one `tab()` per group. A tab that moved between groups used to be
/// dropped by its old layer and created by the new one, and `TerminalView::drop` closes
/// the shell — moving a tab killed it (roadmap invariant 1). Here the tab keeps its view
/// and only its rectangle and visibility change.
fn terminal_tab_views(
    window_tab_data: Rc<WindowTabData>,
    terminal: TerminalPanelData,
    workspace: Option<WorkspaceId>,
) -> impl View {
    let tab_info = terminal.tab_info;
    let panel = window_tab_data.panel.clone();
    let origin = panel.workbench_origin;

    dyn_stack(
        move || {
            tab_info.with(|info| info.tabs.iter().cloned().collect::<Vec<_>>())
        },
        |(_, tab)| tab.terminal_tab_id,
        move |(tab_index, tab)| {
            let placement_data = window_tab_data.clone();
            let placement_terminal = terminal.clone();
            let panel = panel.clone();
            let tab_for_style = tab.clone();
            let tab_id = tab_for_style.terminal_tab_id;
            let click_terminal = terminal.clone();
            let click_focus = window_tab_data.common.focus;
            container(terminal_tab_split(
                terminal.clone(),
                tab,
                tab_index.get_untracked(),
            ))
            // Clicking a pane selects its tab. Keys follow `tab_info.active`, so with more
            // than one group a click that only moved focus left the typing going to
            // whichever tab was active before.
            .on_event_cont(EventListener::PointerDown, move |_| {
                let tab_info = click_terminal.tab_info;
                tab_info.update(|info| {
                    let active = info.tabs.get(info.active).map(|(_, tab)| tab.terminal_tab_id);
                    if active != Some(tab_id) {
                        if let Some(index) = info
                            .tabs
                            .iter()
                            .position(|(_, tab)| tab.terminal_tab_id == tab_id)
                        {
                            info.active = index;
                        }
                    }
                });
                if click_focus.get_untracked() != Focus::Panel(PanelKind::Terminal) {
                    click_focus.set(Focus::Panel(PanelKind::Terminal));
                }
            })
            .style(move |s| {
                let group = tab_group(&placement_data, workspace, &tab_for_style);
                let focused = group_active_tab_id(
                    &placement_data,
                    &placement_terminal,
                    workspace,
                    group,
                );
                let visible = focused == Some(tab_for_style.terminal_tab_id);
                let slot = slot_for(&panel, group);
                let bar_height = group_bar_height(&panel, group);
                let rect = content_rect(slot, bar_height as f64);
                let origin = origin.get();
                s.absolute()
                    .inset_left((rect.x0 - origin.x) as f32)
                    .inset_top((rect.y0 - origin.y) as f32)
                    .width(rect.width() as f32)
                    .height(rect.height() as f32)
                    .pointer_events_auto()
                    .apply_if(
                        !visible || rect.width() < 1.0 || rect.height() < 1.0,
                        |s| s.hide(),
                    )
            })
        },
    )
}

fn tab_secondary_click(
    internal_command: Listener<InternalCommand>,
    view_id: ViewId,
    tab_index: usize,
    terminal_index: usize,
    term_id: TermId,
) {
    let mut menu = Menu::new("");
    menu = menu
        .entry(MenuItem::new("Stop").action(move || {
            internal_command.send(InternalCommand::StopTerminal { term_id });
        }))
        .entry(MenuItem::new("Restart").action(move || {
            internal_command.send(InternalCommand::RestartTerminal { term_id });
        }))
        .entry(MenuItem::new("Clear All").action(move || {
            internal_command.send(InternalCommand::ClearTerminalBuffer {
                view_id,
                tab_index,
                terminal_index,
            });
        }));
    show_context_menu(menu, None);
}

#[cfg(test)]
mod tests {
    use super::{content_rect, group_for, group_indices, tab_dock_accepted, TerminalGroup};
    use crate::surface::Dock;
    use crate::terminal::zones::{ZoneId, ZoneLayout};
    use floem::kurbo::Rect;

    /// The docks that reserve a group besides the panel's own in the default layout.
    const STAGE: &[Dock] = &[Dock::Stage];
    /// The same, with the right dock open: the third group.
    const STAGE_AND_RIGHT: &[Dock] = &[Dock::Stage, Dock::Right];

    fn rows() -> ZoneLayout {
        ZoneLayout::default_rows()
    }

    /// Resolve a dock record to the group each tab draws in, with no explicit zone.
    fn groups(
        docks: &[Option<Dock>],
        layout: &ZoneLayout,
        grouped: bool,
        panel_dock: Dock,
        hosted: &[Dock],
    ) -> Vec<TerminalGroup> {
        docks
            .iter()
            .map(|dock| group_for(None, *dock, grouped, panel_dock, hosted, layout))
            .collect()
    }

    #[test]
    fn a_docks_row_is_the_zone_that_row_draws() {
        let layout = rows();
        let leaves = layout.leaves();
        let recorded = vec![Some(Dock::Bottom), Some(Dock::Stage), Some(Dock::Stage)];
        let resolved = groups(&recorded, &layout, true, Dock::Bottom, STAGE_AND_RIGHT);
        assert_eq!(
            resolved,
            vec![
                TerminalGroup::Zone(leaves[1]),
                TerminalGroup::Zone(leaves[0]),
                TerminalGroup::Zone(leaves[0]),
            ],
            "the bottom dock is the second row and the stage the first"
        );
        // Order follows the panel's tab list, not the strip order: a group is a projection.
        assert_eq!(
            group_indices(&resolved, TerminalGroup::Zone(leaves[1]), 0),
            (vec![0], 0)
        );
        assert_eq!(
            group_indices(&resolved, TerminalGroup::Zone(leaves[0]), 0),
            (vec![1, 2], 0)
        );
    }

    #[test]
    fn a_recorded_zone_wins_over_the_dock() {
        let layout = rows();
        let leaves = layout.leaves();
        assert_eq!(
            group_for(
                Some(leaves[0]),
                Some(Dock::Bottom),
                true,
                Dock::Bottom,
                STAGE,
                &layout
            ),
            TerminalGroup::Zone(leaves[0]),
            "a tab placed in the first row draws there, whatever dock recorded it"
        );
    }

    #[test]
    fn a_zone_the_tree_no_longer_has_falls_back_to_the_dock() {
        let layout = rows();
        let leaves = layout.leaves();
        assert_eq!(
            group_for(
                Some(ZoneId::next()),
                Some(Dock::Stage),
                true,
                Dock::Bottom,
                STAGE,
                &layout
            ),
            TerminalGroup::Zone(leaves[0]),
            "a stale placement cannot hide a tab"
        );
    }

    #[test]
    fn the_right_dock_is_a_group_of_its_own_until_it_closes() {
        let layout = rows();
        let leaves = layout.leaves();
        assert_eq!(
            group_for(
                None,
                Some(Dock::Right),
                true,
                Dock::Bottom,
                STAGE_AND_RIGHT,
                &layout
            ),
            TerminalGroup::Right
        );
        assert_eq!(
            group_for(None, Some(Dock::Right), true, Dock::Bottom, STAGE, &layout),
            TerminalGroup::Zone(leaves[1]),
            "a closed column hands its tabs back to the row that owns them"
        );
    }

    #[test]
    fn grouping_off_is_one_group_whatever_the_record_says() {
        let layout = rows();
        let recorded = vec![Some(Dock::Bottom), Some(Dock::Stage), Some(Dock::Right)];
        let resolved = groups(&recorded, &layout, false, Dock::Bottom, STAGE_AND_RIGHT);
        assert!(resolved.iter().all(|group| *group == TerminalGroup::All));
        assert_eq!(
            group_indices(&resolved, TerminalGroup::All, 2),
            (vec![0, 1, 2], 2)
        );
        assert_eq!(
            group_indices(&resolved, TerminalGroup::Zone(layout.leaves()[0]), 0),
            (Vec::new(), 0),
            "a zone group must list nothing while the one group already has every tab"
        );
    }

    #[test]
    fn the_panel_in_the_stage_owns_every_tab() {
        let layout = rows();
        let leaves = layout.leaves();
        let recorded = vec![Some(Dock::Stage), Some(Dock::Stage)];
        let resolved = groups(&recorded, &layout, true, Dock::Stage, STAGE_AND_RIGHT);
        assert!(resolved
            .iter()
            .all(|group| *group == TerminalGroup::Zone(leaves[0])));
        assert_eq!(
            group_indices(&resolved, TerminalGroup::Zone(leaves[0]), 1),
            (vec![0, 1], 1)
        );
    }

    #[test]
    fn the_panel_in_the_right_dock_owns_every_tab_there() {
        let layout = rows();
        let recorded = vec![Some(Dock::Right), Some(Dock::Right)];
        let resolved = groups(&recorded, &layout, true, Dock::Right, STAGE_AND_RIGHT);
        assert!(resolved.iter().all(|group| *group == TerminalGroup::Right));
        assert_eq!(
            group_indices(&resolved, TerminalGroup::Right, 1),
            (vec![0, 1], 1)
        );
    }

    #[test]
    fn focus_maps_into_the_group_and_falls_back_to_its_first_tab() {
        let layout = rows();
        let leaves = layout.leaves();
        let recorded = vec![Some(Dock::Bottom), Some(Dock::Stage), Some(Dock::Stage)];
        let resolved = groups(&recorded, &layout, true, Dock::Bottom, STAGE);
        // Focus on the last tab, which is the stage group's second entry...
        assert_eq!(
            group_indices(&resolved, TerminalGroup::Zone(leaves[0]), 2),
            (vec![1, 2], 1)
        );
        // ...and the panel's group, which does not hold it, focuses its own first tab.
        assert_eq!(
            group_indices(&resolved, TerminalGroup::Zone(leaves[1]), 2),
            (vec![0], 0)
        );
    }

    #[test]
    fn a_tab_in_a_dock_with_no_group_renders_in_the_panels_row() {
        // Nothing places a group in the rail, and an unrecorded tab has no dock at all, so
        // both must land in a row that draws instead of disappearing.
        let layout = rows();
        let leaves = layout.leaves();
        assert_eq!(
            group_for(None, Some(Dock::Rail), true, Dock::Bottom, STAGE_AND_RIGHT, &layout),
            TerminalGroup::Zone(leaves[1])
        );
        assert_eq!(
            group_for(None, None, true, Dock::Bottom, STAGE_AND_RIGHT, &layout),
            TerminalGroup::Zone(leaves[1])
        );
    }

    #[test]
    fn a_content_rect_starts_below_its_bar() {
        let slot = Rect::from_origin_size((10.0, 20.0), (300.0, 200.0));
        let rect = content_rect(slot, 30.0);
        assert_eq!((rect.x0, rect.y0), (10.0, 50.0));
        assert_eq!((rect.width(), rect.height()), (300.0, 170.0));
        assert_eq!(
            content_rect(slot, 400.0).height(),
            0.0,
            "a slot shorter than its bar shows nothing"
        );
        assert_eq!(content_rect(slot, -5.0).y0, 20.0);
    }

    #[test]
    fn a_single_tab_lands_where_a_group_reserves_space() {
        // The stage always renders a group of its own...
        assert!(tab_dock_accepted(Dock::Stage, Dock::Bottom, STAGE));
        // ...and so does the dock the panel occupies.
        assert!(tab_dock_accepted(Dock::Bottom, Dock::Bottom, STAGE));
        // The right dock takes one while its column reserves space for the group.
        assert!(tab_dock_accepted(Dock::Right, Dock::Bottom, STAGE_AND_RIGHT));
        // A closed right dock, or the rail, takes none.
        assert!(!tab_dock_accepted(Dock::Right, Dock::Bottom, STAGE));
        assert!(!tab_dock_accepted(Dock::Rail, Dock::Bottom, STAGE_AND_RIGHT));
        assert!(!tab_dock_accepted(Dock::Bottom, Dock::Stage, STAGE_AND_RIGHT));
    }
}
