use std::{rc::Rc, sync::Arc};

use floem::{
    kurbo::Size,
    reactive::{
        Memo, RwSignal, Scope, SignalGet, SignalUpdate, SignalWith, use_context,
    },
};
use serde::{Deserialize, Serialize};

use super::{
    kind::PanelKind,
    position::{PanelContainerPosition, PanelPosition},
    style::PanelStyle,
};
use crate::{
    db::CubiculumDb,
    surface::Dock,
    window_tab::{CommonData, Focus},
};

pub type PanelOrder = im::HashMap<PanelPosition, im::Vector<PanelKind>>;

/// Make sure the Projects tab exists in a loaded panel order.
///
/// A saved layout predates this panel, so loading it verbatim would hide the tab
/// entirely; it belongs first in the left group, like the default order.
pub fn ensure_projects_panel(mut order: PanelOrder) -> PanelOrder {
    let left = order.entry(PanelPosition::LeftTop).or_default();
    if !left.contains(&PanelKind::Projects) {
        left.insert(0, PanelKind::Projects);
    }
    order
}

pub fn default_panel_order() -> PanelOrder {
    let mut order = PanelOrder::new();
    order.insert(
        PanelPosition::LeftTop,
        im::vector![
            PanelKind::Projects,
            PanelKind::FileExplorer,
            PanelKind::Plugin,
            PanelKind::SourceControl,
            PanelKind::Debug,
        ],
    );
    order.insert(
        PanelPosition::BottomLeft,
        im::vector![
            PanelKind::Terminal,
            PanelKind::Search,
            PanelKind::Problem,
            PanelKind::CallHierarchy,
            PanelKind::References,
            PanelKind::Implementation
        ],
    );
    order.insert(
        PanelPosition::RightTop,
        im::vector![PanelKind::DocumentSymbol,],
    );

    order
}

fn default_panel_styles() -> im::HashMap<PanelPosition, PanelStyle> {
    let mut styles = im::HashMap::new();
    for (position, shown) in [
        (PanelPosition::LeftTop, true),
        (PanelPosition::LeftBottom, false),
        (PanelPosition::BottomLeft, true),
        (PanelPosition::BottomRight, false),
        (PanelPosition::RightTop, false),
        (PanelPosition::RightBottom, false),
    ] {
        styles.insert(
            position,
            PanelStyle {
                active: 0,
                shown,
                maximized: false,
            },
        );
    }
    styles
}

fn default_panel_size() -> PanelSize {
    PanelSize {
        left: 250.0,
        left_split: 0.5,
        bottom: 300.0,
        bottom_split: 0.5,
        right: 250.0,
        right_split: 0.5,
    }
}

#[derive(Clone, Copy, Serialize, Deserialize, Hash, PartialEq, Eq)]
pub enum PanelSection {
    OpenEditor,
    FileExplorer,
    Error,
    Warn,
    Changes,
    Installed,
    Available,
    Process,
    Variable,
    StackFrame,
    Breakpoint,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PanelSize {
    pub left: f64,
    pub left_split: f64,
    pub bottom: f64,
    pub bottom_split: f64,
    pub right: f64,
    pub right_split: f64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct PanelInfo {
    pub panels: PanelOrder,
    pub styles: im::HashMap<PanelPosition, PanelStyle>,
    pub size: PanelSize,
    pub sections: im::HashMap<PanelSection, bool>,
    /// The editor area sits in the right dock instead of the stage. Absent in older
    /// records, which restore it to the stage.
    #[serde(default)]
    pub editor_in_right: bool,
    /// The terminal panel sits in the stage instead of its dock. Absent in older records,
    /// which restore it to its dock.
    #[serde(default)]
    pub terminal_in_stage: bool,
    /// The terminal area's zone tree. Absent in older records, which restore the two rows
    /// the terminal has always had: the stage's row above the bottom row.
    #[serde(default = "crate::terminal::zones::ZoneLayout::default_rows")]
    pub terminal_zones: crate::terminal::zones::ZoneLayout,
}

#[derive(Clone)]
pub struct PanelData {
    pub panels: RwSignal<PanelOrder>,
    pub styles: RwSignal<im::HashMap<PanelPosition, PanelStyle>>,
    pub size: RwSignal<PanelSize>,
    pub available_size: Memo<Size>,
    pub sections: RwSignal<im::HashMap<PanelSection, RwSignal<bool>>>,
    /// Window-relative rectangle of the placeholder where the terminal panel is docked.
    /// The terminal views are mounted once, outside any dock; they follow this rectangle.
    pub terminal_slot: RwSignal<floem::kurbo::Rect>,
    /// Window-relative origin of the workbench the terminal layer is placed in.
    pub workbench_origin: RwSignal<floem::kurbo::Point>,
    /// Whether the editor area sits in the right dock instead of the stage.
    pub editor_in_right: RwSignal<bool>,
    /// Opening a file moves the editor area to the right dock first.
    pub files_open_right: RwSignal<bool>,
    /// Whether the terminal sits in the stage (below the editor) instead of its dock.
    pub terminal_in_stage: RwSignal<bool>,
    pub terminal_stage_slot: RwSignal<floem::kurbo::Rect>,
    /// The terminal area's zone tree, saved with the rest of the layout.
    pub terminal_zones: RwSignal<crate::terminal::zones::ZoneLayout>,
    /// Space reserved in the right dock for a terminal group of its own, above the dock's
    /// panels. Empty unless that column holds a placeholder (`[terminal] docked-groups`,
    /// `docs/terminal-groups.md` step 4).
    pub terminal_right_slot: RwSignal<floem::kurbo::Rect>,
    /// Measured height of each group's terminal tab bar, by group. The mounted tab content
    /// starts below its own group's bar, so one bar being measured never moves another
    /// group's tabs. A group that has not been measured yet reads as zero.
    pub terminal_zone_bar_heights:
        RwSignal<im::HashMap<crate::panel::terminal_view::TerminalGroup, f32>>,
    /// Measured height of the dock group's terminal tab bar. The mounted tab content
    /// starts below it. Kept for the single-group layout, which draws no zone bars.
    pub terminal_bar_height: RwSignal<f32>,
    /// Same for the stage group's tab bar.
    pub terminal_stage_bar_height: RwSignal<f32>,
    /// Same for the right dock's group.
    pub terminal_right_bar_height: RwSignal<f32>,
    pub editor_stage_slot: RwSignal<floem::kurbo::Rect>,
    pub editor_right_slot: RwSignal<floem::kurbo::Rect>,
    pub common: Rc<CommonData>,
}

impl PanelData {
    pub fn new(
        cx: Scope,
        panels: im::HashMap<PanelPosition, im::Vector<PanelKind>>,
        available_size: Memo<Size>,
        sections: im::HashMap<PanelSection, bool>,
        common: Rc<CommonData>,
    ) -> Self {
        let panels = cx.create_rw_signal(panels);

        let styles = cx.create_rw_signal(default_panel_styles());
        let size = cx.create_rw_signal(default_panel_size());
        let sections = cx.create_rw_signal(
            sections
                .into_iter()
                .map(|(key, value)| (key, cx.create_rw_signal(value)))
                .collect(),
        );

        Self {
            panels,
            styles,
            size,
            available_size,
            sections,
            terminal_slot: cx.create_rw_signal(floem::kurbo::Rect::ZERO),
            workbench_origin: cx.create_rw_signal(floem::kurbo::Point::ZERO),
            editor_in_right: cx.create_rw_signal(false),
            files_open_right: cx.create_rw_signal(false),
            terminal_in_stage: cx.create_rw_signal(false),
            terminal_stage_slot: cx.create_rw_signal(floem::kurbo::Rect::ZERO),
            terminal_zones: cx
                .create_rw_signal(crate::terminal::zones::ZoneLayout::default_rows()),
            terminal_right_slot: cx.create_rw_signal(floem::kurbo::Rect::ZERO),
            terminal_zone_bar_heights: cx.create_rw_signal(im::HashMap::new()),
            terminal_bar_height: cx.create_rw_signal(0.0),
            terminal_stage_bar_height: cx.create_rw_signal(0.0),
            terminal_right_bar_height: cx.create_rw_signal(0.0),
            editor_stage_slot: cx.create_rw_signal(floem::kurbo::Rect::ZERO),
            editor_right_slot: cx.create_rw_signal(floem::kurbo::Rect::ZERO),
            common,
        }
    }

    pub fn panel_info(&self) -> PanelInfo {
        PanelInfo {
            panels: self.panels.get_untracked(),
            styles: self.styles.get_untracked(),
            size: self.size.get_untracked(),
            sections: self
                .sections
                .get_untracked()
                .into_iter()
                .map(|(key, value)| (key, value.get_untracked()))
                .collect(),
            editor_in_right: self.editor_in_right.get_untracked(),
            terminal_in_stage: self.terminal_in_stage.get_untracked(),
            terminal_zones: self.terminal_zones.get_untracked(),
        }
    }

    /// Apply a saved panel layout: order, visibility, fractions, which sections are open,
    /// and where the editor and terminal layers sit.
    ///
    /// Only signals change, so panel views are moved or shown/hidden rather than
    /// rebuilt. That is what keeps a workspace switch from disturbing terminals.
    pub fn restore_layout(&self, info: &PanelInfo) {
        self.panels.set(ensure_projects_panel(info.panels.clone()));
        self.styles.set(info.styles.clone());
        self.size.set(info.size.clone());
        self.editor_in_right.set(info.editor_in_right);
        self.terminal_in_stage.set(info.terminal_in_stage);
        let mut zones = info.terminal_zones.clone();
        zones.normalise();
        // The record's ids are the authority: reserve them before anything can split a zone.
        zones.reserve_ids();
        self.terminal_zones.set(zones);
        // Sections are saved with the record, so they have to come back with it; they used
        // to be captured by `panel_info` and dropped here, which lost every collapsed
        // section on a workspace switch or a relaunch.
        for (section, open) in info.sections.iter() {
            self.section_open(*section).set(*open);
        }
    }

    /// The layout a fresh window starts with.
    pub fn default_info() -> PanelInfo {
        PanelInfo {
            panels: default_panel_order(),
            styles: default_panel_styles(),
            size: default_panel_size(),
            sections: im::HashMap::new(),
            editor_in_right: false,
            terminal_in_stage: false,
            terminal_zones: crate::terminal::zones::ZoneLayout::default_rows(),
        }
    }

    /// Restore the default panel layout without rebuilding any view.
    ///
    /// This is the whole record, not only order and fractions. A reset used to leave
    /// `editor_in_right` and `terminal_in_stage` behind, so with the terminal moved under the
    /// editor a reset put its panel back in the bottom dock while the layer kept following the
    /// stage: the dock drew an empty placeholder and the terminal stayed below the editor. The
    /// command's `sync_terminal_dock` then re-recorded that stale dock. Resetting through
    /// `restore_layout` means a new placement flag cannot be missed here again.
    pub fn reset_layout(&self) {
        self.restore_layout(&Self::default_info());
    }

    pub fn is_container_shown(
        &self,
        position: &PanelContainerPosition,
        tracked: bool,
    ) -> bool {
        self.is_position_shown(&position.first(), tracked)
            || self.is_position_shown(&position.second(), tracked)
    }

    pub fn is_position_empty(
        &self,
        position: &PanelPosition,
        tracked: bool,
    ) -> bool {
        if tracked {
            self.panels
                .with(|panels| panels.get(position).map(|p| p.is_empty()))
                .unwrap_or(true)
        } else {
            self.panels
                .with_untracked(|panels| panels.get(position).map(|p| p.is_empty()))
                .unwrap_or(true)
        }
    }

    pub fn is_position_shown(
        &self,
        position: &PanelPosition,
        tracked: bool,
    ) -> bool {
        let styles = if tracked {
            self.styles.get()
        } else {
            self.styles.get_untracked()
        };
        styles.get(position).map(|s| s.shown).unwrap_or(false)
    }

    pub fn panel_position(
        &self,
        kind: &PanelKind,
    ) -> Option<(usize, PanelPosition)> {
        self.panels
            .with_untracked(|panels| panel_position(panels, kind))
    }

    /// The dock the terminal group currently occupies.
    ///
    /// The stage is not a panel position, so a terminal placed below the editor reports
    /// `Stage`; otherwise the panel's container decides. `Bottom` is the fallback for a
    /// panel that is in no container at all, which is where terminals start. This is what
    /// lets the workspace's `DockSet` record the dock that actually holds the tabs.
    ///
    /// This is the one place the stage flag becomes a dock. The group projection, the bars
    /// and the tab placements all ask about a `Dock` (`docs/terminal-groups.md`, step 4), so
    /// a second group is a dock question rather than an "in the stage" one. `tracked` picks
    /// whether a read re-runs the caller when the panel moves.
    pub fn terminal_dock(&self, tracked: bool) -> Dock {
        let in_stage = if tracked {
            self.terminal_in_stage.get()
        } else {
            self.terminal_in_stage.get_untracked()
        };
        if in_stage {
            return Dock::Stage;
        }
        self.panel_position(&PanelKind::Terminal)
            .map(|(_, position)| position.dock())
            .unwrap_or(Dock::Bottom)
    }

    pub fn is_panel_visible(&self, kind: &PanelKind) -> bool {
        if let Some((index, position)) = self.panel_position(kind) {
            if let Some(style) = self
                .styles
                .with_untracked(|styles| styles.get(&position).cloned())
            {
                return style.active == index && style.shown;
            }
        }
        false
    }

    pub fn show_panel(&self, kind: &PanelKind) {
        if let Some((index, position)) = self.panel_position(kind) {
            self.styles.update(|styles| {
                if let Some(style) = styles.get_mut(&position) {
                    style.shown = true;
                    style.active = index;
                }
            });
        }
    }

    pub fn hide_panel(&self, kind: &PanelKind) {
        if let Some((_, position)) = self.panel_position(kind) {
            if let Some((active_panel, _)) =
                self.active_panel_at_position(&position, false)
            {
                if &active_panel == kind {
                    self.set_shown(&position, false);
                    let peer_position = position.peer();
                    if let Some(order) = self
                        .panels
                        .with_untracked(|panels| panels.get(&peer_position).cloned())
                    {
                        if order.is_empty() {
                            self.set_shown(&peer_position, false);
                        }
                    }
                }
            }
        }
    }

    /// Get the active panel kind at that position, if any.  
    /// `tracked` decides whether it should track the signal or not.
    pub fn active_panel_at_position(
        &self,
        position: &PanelPosition,
        tracked: bool,
    ) -> Option<(PanelKind, bool)> {
        let style = if tracked {
            self.styles.with(|styles| styles.get(position).cloned())?
        } else {
            self.styles
                .with_untracked(|styles| styles.get(position).cloned())?
        };
        let order = if tracked {
            self.panels.with(|panels| panels.get(position).cloned())?
        } else {
            self.panels
                .with_untracked(|panels| panels.get(position).cloned())?
        };
        order
            .get(style.active)
            .cloned()
            .or_else(|| order.last().cloned())
            .map(|p| (p, style.shown))
    }

    pub fn set_shown(&self, position: &PanelPosition, shown: bool) {
        self.styles.update(|styles| {
            if let Some(style) = styles.get_mut(position) {
                style.shown = shown;
            }
        });
    }

    pub fn toggle_active_maximize(&self) {
        let focus = self.common.focus.get_untracked();
        if let Focus::Panel(kind) = focus {
            if let Some((_, pos)) = self.panel_position(&kind) {
                if pos.is_bottom() {
                    self.toggle_bottom_maximize();
                }
            }
        }
    }

    pub fn toggle_maximize(&self, kind: &PanelKind) {
        if let Some((_, p)) = self.panel_position(kind) {
            if p.is_bottom() {
                self.toggle_bottom_maximize();
            }
        }
    }

    pub fn toggle_bottom_maximize(&self) {
        let maximized = !self.panel_bottom_maximized(false);
        self.styles.update(|styles| {
            if let Some(style) = styles.get_mut(&PanelPosition::BottomLeft) {
                style.maximized = maximized;
            }
            if let Some(style) = styles.get_mut(&PanelPosition::BottomRight) {
                style.maximized = maximized;
            }
        });
    }

    pub fn panel_bottom_maximized(&self, tracked: bool) -> bool {
        let styles = if tracked {
            self.styles.get()
        } else {
            self.styles.get_untracked()
        };
        styles
            .get(&PanelPosition::BottomLeft)
            .map(|p| p.maximized)
            .unwrap_or(false)
            || styles
                .get(&PanelPosition::BottomRight)
                .map(|p| p.maximized)
                .unwrap_or(false)
    }

    pub fn toggle_container_visual(&self, position: &PanelContainerPosition) {
        let is_hidden = !self.is_container_shown(position, false);
        if is_hidden {
            self.styles.update(|styles| {
                let style = styles.entry(position.first()).or_default();
                style.shown = true;
                let style = styles.entry(position.second()).or_default();
                style.shown = true;
            });
        } else {
            if let Some((kind, _)) =
                self.active_panel_at_position(&position.second(), false)
            {
                self.hide_panel(&kind);
            }
            if let Some((kind, _)) =
                self.active_panel_at_position(&position.first(), false)
            {
                self.hide_panel(&kind);
            }
            self.styles.update(|styles| {
                let style = styles.entry(position.first()).or_default();
                style.shown = false;
                let style = styles.entry(position.second()).or_default();
                style.shown = false;
            });
        }
    }

    pub fn move_panel_to_position(&self, kind: PanelKind, position: &PanelPosition) {
        let current_position = self.panel_position(&kind);
        if current_position.as_ref().map(|(_, pos)| pos) == Some(position) {
            return;
        }

        let mut new_index_at_old_position = None;
        let index = self
            .panels
            .try_update(|panels| {
                if let Some((index, current_position)) = current_position {
                    if let Some(panels) = panels.get_mut(&current_position) {
                        panels.remove(index);

                        let max_index = panels.len().saturating_sub(1);
                        if index > max_index {
                            new_index_at_old_position = Some(max_index);
                        }
                    }
                }
                let panels = panels.entry(*position).or_default();
                panels.push_back(kind);
                panels.len() - 1
            })
            .unwrap();
        let remaining = self.panels.get_untracked();
        self.styles.update(|styles| {
            if let Some((_, current_position)) = current_position {
                if let Some(new_index) = new_index_at_old_position {
                    let style = styles.entry(current_position).or_default();
                    style.active = new_index;
                }
            }

            let style = styles.entry(*position).or_default();
            style.active = index;
            style.shown = true;

            // A dock whose last panel just left has to collapse, not linger empty.
            if let Some((_, current_position)) = current_position {
                collapse_emptied_positions(&remaining, styles, current_position);
            }
        });

        let db: Arc<CubiculumDb> = use_context().unwrap();
        db.save_panel_orders(self.panels.get_untracked());
    }

    pub fn section_open(&self, section: PanelSection) -> RwSignal<bool> {
        let open = self
            .sections
            .with_untracked(|sections| sections.get(&section).cloned());
        if let Some(open) = open {
            return open;
        }

        let open = self.common.scope.create_rw_signal(true);
        self.sections.update(|sections| {
            sections.insert(section, open);
        });
        open
    }
}

/// Narrowest right dock that can host the editor (roadmap 4.3).
pub const MIN_EDITOR_DOCK_WIDTH: f64 = 320.0;

/// Width the right dock needs before an editor moves into it. A narrower dock is grown
/// rather than refused, so "Move Editor to Right Dock" always does what it says.
pub fn right_dock_width_for_editor(current: f64) -> f64 {
    current.max(MIN_EDITOR_DOCK_WIDTH)
}

/// Height of the strip that stands in for a collapsed bottom dock.
///
/// Roadmap 4.3: the bottom region is "a thin strip when collapsed, with a terminal
/// button in its right corner". A collapsed dock used to take no space and draw nothing,
/// so the mouse had no way back to it.
pub const BOTTOM_STRIP_HEIGHT: f64 = 26.0;

/// The band the workbench leaves at the bottom for the bottom dock.
///
/// A collapsed dock still reserves its strip — in the stage and under the right dock
/// alike — so the strip cannot cover the terminal above it. A shown but maximized dock
/// takes the workbench's whole height; otherwise the stored height wins.
pub fn bottom_reserved_height(
    container_shown: bool,
    maximized: bool,
    stored: f64,
    workbench_height: f64,
) -> f64 {
    if !container_shown {
        BOTTOM_STRIP_HEIGHT
    } else if maximized {
        workbench_height
    } else {
        stored
    }
}

/// Whether a dock can host the editor area.
///
/// The editor split is mounted once and follows a placeholder, and there is one of those
/// in the stage and in the right dock only. Those are therefore the docks a dragged file
/// tab can be dropped on; the bottom dock and the rail have no editor placeholder, so a
/// drop there is refused rather than recorded somewhere nothing draws.
pub fn editor_dock_accepted(dock: Dock) -> bool {
    matches!(dock, Dock::Stage | Dock::Right)
}

pub fn panel_position(
    order: &PanelOrder,
    kind: &PanelKind,
) -> Option<(usize, PanelPosition)> {
    for (pos, panels) in order.iter() {
        let index = panels.iter().position(|k| k == kind);
        if let Some(index) = index {
            return Some((index, *pos));
        }
    }
    None
}

/// Hide the positions of `position`'s container that hold no panel.
///
/// Roadmap 4.3: dropping the last tab out of a dock collapses it. Moving a panel used to
/// leave the old position `shown` with an empty panel list, so the dock stayed open and
/// empty — the state the right dock was left in after a panel was dragged back out of it.
/// Hiding is per position rather than per container: the other half of the container can
/// still hold panels, and the container only disappears once neither half is shown.
///
/// Returns the positions that were actually hidden, so a caller can tell a collapse from
/// a no-op.
pub fn collapse_emptied_positions(
    order: &PanelOrder,
    styles: &mut im::HashMap<PanelPosition, PanelStyle>,
    position: PanelPosition,
) -> Vec<PanelPosition> {
    let is_empty = |position: PanelPosition| {
        order
            .get(&position)
            .map(|panels| panels.is_empty())
            .unwrap_or(true)
    };

    let mut hidden = Vec::new();
    for position in [position, position.peer()] {
        if !is_empty(position) {
            continue;
        }
        let style = styles.entry(position).or_default();
        if style.shown {
            style.shown = false;
            hidden.push(position);
        }
    }
    hidden
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_right_dock_grows_to_fit_the_editor() {
        assert_eq!(right_dock_width_for_editor(250.0), MIN_EDITOR_DOCK_WIDTH);
        assert_eq!(right_dock_width_for_editor(320.0), 320.0);
        assert_eq!(right_dock_width_for_editor(480.0), 480.0);
    }

    #[test]
    fn a_collapsed_bottom_dock_reserves_its_strip() {
        assert_eq!(
            bottom_reserved_height(false, false, 300.0, 900.0),
            BOTTOM_STRIP_HEIGHT
        );
        // A maximized flag left behind by the collapse must not reserve the window.
        assert_eq!(
            bottom_reserved_height(false, true, 300.0, 900.0),
            BOTTOM_STRIP_HEIGHT
        );
        assert_eq!(bottom_reserved_height(true, false, 300.0, 900.0), 300.0);
        assert_eq!(bottom_reserved_height(true, true, 300.0, 900.0), 900.0);
    }

    #[test]
    fn only_the_stage_and_the_right_dock_take_an_editor() {
        assert!(editor_dock_accepted(Dock::Stage));
        assert!(editor_dock_accepted(Dock::Right));
        // No editor placeholder lives in these, so a file tab dropped on one is refused.
        assert!(!editor_dock_accepted(Dock::Bottom));
        assert!(!editor_dock_accepted(Dock::Rail));
    }

    fn shown_styles() -> im::HashMap<PanelPosition, PanelStyle> {
        let mut styles = im::HashMap::new();
        for position in [
            PanelPosition::LeftTop,
            PanelPosition::LeftBottom,
            PanelPosition::BottomLeft,
            PanelPosition::BottomRight,
            PanelPosition::RightTop,
            PanelPosition::RightBottom,
        ] {
            styles.insert(
                position,
                PanelStyle {
                    shown: true,
                    ..Default::default()
                },
            );
        }
        styles
    }

    #[test]
    fn the_last_panel_leaving_a_dock_collapses_the_whole_dock() {
        // The terminal was the right dock's only panel and has just moved to the bottom.
        let mut order = PanelOrder::new();
        order.insert(PanelPosition::RightTop, im::Vector::new());
        let mut styles = shown_styles();

        let hidden = collapse_emptied_positions(
            &order,
            &mut styles,
            PanelPosition::RightTop,
        );

        assert_eq!(
            hidden,
            vec![PanelPosition::RightTop, PanelPosition::RightBottom],
            "an empty dock must collapse instead of staying open"
        );
        assert!(!styles[&PanelPosition::RightTop].shown);
        assert!(!styles[&PanelPosition::RightBottom].shown);
        assert!(
            styles[&PanelPosition::BottomLeft].shown,
            "the receiving dock is untouched"
        );
    }

    #[test]
    fn a_dock_whose_other_half_still_holds_a_panel_stays_open() {
        let mut order = PanelOrder::new();
        order.insert(PanelPosition::RightTop, im::Vector::new());
        order.insert(
            PanelPosition::RightBottom,
            im::vector![PanelKind::Search],
        );
        let mut styles = shown_styles();

        let hidden = collapse_emptied_positions(
            &order,
            &mut styles,
            PanelPosition::RightTop,
        );

        assert_eq!(hidden, vec![PanelPosition::RightTop]);
        assert!(!styles[&PanelPosition::RightTop].shown);
        assert!(
            styles[&PanelPosition::RightBottom].shown,
            "a sibling panel keeps the dock up"
        );
    }

    #[test]
    fn a_position_that_still_holds_panels_is_left_shown() {
        let mut order = PanelOrder::new();
        order.insert(
            PanelPosition::LeftTop,
            im::vector![PanelKind::Projects, PanelKind::FileExplorer],
        );
        order.insert(PanelPosition::LeftBottom, im::Vector::new());
        let mut styles = shown_styles();

        let hidden = collapse_emptied_positions(
            &order,
            &mut styles,
            PanelPosition::LeftTop,
        );

        assert_eq!(
            hidden,
            vec![PanelPosition::LeftBottom],
            "only the empty half is hidden"
        );
        assert!(styles[&PanelPosition::LeftTop].shown);
    }

    #[test]
    fn collapsing_an_already_collapsed_dock_reports_nothing() {
        let order = PanelOrder::new();
        let mut styles = im::HashMap::new();

        assert!(collapse_emptied_positions(&order, &mut styles, PanelPosition::BottomLeft)
            .is_empty());
        assert!(collapse_emptied_positions(&order, &mut styles, PanelPosition::BottomLeft)
            .is_empty());
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;

    #[test]
    fn a_layout_reset_puts_the_editor_and_the_terminal_back_in_their_default_docks() {
        // `reset_layout` applies exactly this record, so anything a reset must undo has to
        // be absent from it.
        let default = PanelData::default_info();
        assert!(
            !default.editor_in_right,
            "a reset returns the editor to the stage"
        );
        assert!(
            !default.terminal_in_stage,
            "a reset returns the terminal to its dock"
        );
        // And that dock is the bottom one, so the reset is coherent with the panel order.
        assert_eq!(
            default
                .panels
                .get(&PanelPosition::BottomLeft)
                .and_then(|panels| panels.get(0).cloned()),
            Some(PanelKind::Terminal)
        );
    }

    #[test]
    fn placement_flags_survive_a_record_and_default_to_the_stage() {
        let mut info = PanelData::default_info();
        info.editor_in_right = true;
        info.terminal_in_stage = true;
        let mut value = serde_json::to_value(&info).unwrap();
        let parsed: PanelInfo = serde_json::from_value(value.clone()).unwrap();
        assert!(parsed.editor_in_right);
        assert!(parsed.terminal_in_stage);

        // An older record has neither key: both must fall back to the pre-move layout.
        let object = value.as_object_mut().unwrap();
        object.remove("editor_in_right");
        object.remove("terminal_in_stage");
        let older: PanelInfo = serde_json::from_value(value).unwrap();
        assert!(
            !older.editor_in_right,
            "an older record restores the editor to the stage"
        );
        assert!(
            !older.terminal_in_stage,
            "an older record restores the terminal to its dock"
        );
    }

    #[test]
    fn terminal_zones_are_saved_and_an_older_record_gets_the_two_rows() {
        let mut info = PanelData::default_info();
        let top = info.terminal_zones.leaves()[0];
        let new_zone = info
            .terminal_zones
            .split(
                top,
                crate::terminal::zones::SplitAxis::Columns,
                crate::terminal::zones::SplitSide::After,
            )
            .unwrap();
        assert_eq!(info.terminal_zones.leaves().len(), 3);

        let mut value = serde_json::to_value(&info).unwrap();
        let parsed: PanelInfo = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(
            parsed.terminal_zones.leaves().len(),
            3,
            "a split survives the record"
        );
        assert!(parsed.terminal_zones.contains(new_zone));

        // A record from before zones existed comes back with the stage row and the
        // bottom row, not an empty terminal area.
        value
            .as_object_mut()
            .unwrap()
            .remove("terminal_zones");
        let older: PanelInfo = serde_json::from_value(value).unwrap();
        assert_eq!(older.terminal_zones.leaves().len(), 2);
    }
}
