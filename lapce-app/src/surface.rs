//! Surfaces: the single vocabulary for "a thing a tab can show".
//!
//! Lapce keeps editor tabs (`EditorTabChild`) and terminal tabs (`TerminalTabData`)
//! in two unrelated systems. Cubiculumcode needs one: a file tab opened in the right
//! dock must be draggable to the stage, and a terminal must be able to live in any
//! of the four docks.
//!
//! This module is deliberately free of `floem`, so the tab algebra can be unit
//! tested without a UI. Phase 2 migrates the existing containers onto these types;
//! rendering keeps its own per-dock views until step 4 of `docs/surfaces.md`.

use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::editor_tab::EditorTabChild;

/// A place a surface can live. Mirrors the roadmap's regions.
///
/// `Bottom` is the default because it is where a tab lands when nothing says otherwise,
/// including in records written before a tab's dock was persisted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Dock {
    Rail,
    Stage,
    Right,
    #[default]
    Bottom,
}

impl Dock {
    pub const ALL: [Dock; 4] = [Dock::Rail, Dock::Stage, Dock::Right, Dock::Bottom];

    pub fn as_str(self) -> &'static str {
        match self {
            Dock::Rail => "rail",
            Dock::Stage => "stage",
            Dock::Right => "right",
            Dock::Bottom => "bottom",
        }
    }

    /// Roadmap invariant 3: only the right dock's `+` asks what to open.
    pub fn opens_surface_chooser(self) -> bool {
        self == Dock::Right
    }

    /// Index into `DockSet`'s fixed array.
    pub fn index(self) -> usize {
        match self {
            Dock::Rail => 0,
            Dock::Stage => 1,
            Dock::Right => 2,
            Dock::Bottom => 3,
        }
    }

    /// What this dock's `+` does. Roadmap invariant 3: only the right dock asks.
    pub fn add_action(self) -> AddAction {
        if self.opens_surface_chooser() {
            AddAction::Chooser
        } else {
            AddAction::NewTerminal
        }
    }
}

/// What the `+` in a dock header does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddAction {
    /// Open a terminal in this dock without asking.
    NewTerminal,
    /// Ask which surface to open (right dock only).
    Chooser,
}

/// What a surface is, independent of the dock currently showing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SurfaceKind {
    Editor,
    Diff,
    Terminal,
    FileTree,
    SourceControl,
    Settings,
    ThemeColorSettings,
    Keymap,
    Volt,
}

impl SurfaceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SurfaceKind::Editor => "editor",
            SurfaceKind::Diff => "diff",
            SurfaceKind::Terminal => "terminal",
            SurfaceKind::FileTree => "file-tree",
            SurfaceKind::SourceControl => "source-control",
            SurfaceKind::Settings => "settings",
            SurfaceKind::ThemeColorSettings => "theme-colors",
            SurfaceKind::Keymap => "keymap",
            SurfaceKind::Volt => "volt",
        }
    }

    pub fn is_terminal(self) -> bool {
        self == SurfaceKind::Terminal
    }
}

static NEXT_SURFACE_ID: AtomicU64 = AtomicU64::new(1);

/// High byte reserved for ids minted by `SurfaceId::next()`; kind-composed ids
/// occupy 0..=8, so the two ranges can never overlap.
const GENERATED_NAMESPACE: u64 = 0xFF;

/// Stable identity for a surface instance.
///
/// The same id follows a tab when it moves between docks; a new id is only minted
/// for a genuinely new surface. This is what lets relocation re-parent a view
/// instead of rebuilding it (roadmap 4.1, item 5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SurfaceId(u64);

impl SurfaceId {
    pub fn next() -> Self {
        Self(
            (GENERATED_NAMESPACE << 56)
                | NEXT_SURFACE_ID.fetch_add(1, Ordering::Relaxed),
        )
    }

    pub fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    /// Compose an id from a surface kind and a raw id.
    ///
    /// Editor child ids currently share one counter (`SettingsId`, `KeymapId` and
    /// `ThemeColorSettingsId` are aliases of the same `Id`), so raw values are
    /// already unique today. Namespacing by kind is deliberate defence: bridged ids
    /// stay collision-free if a kind ever gets its own counter, and they can never
    /// collide with ids minted by `next()`.
    pub fn from_parts(kind: SurfaceKind, raw: u64) -> Self {
        Self(((kind as u64) << 56) | (raw & 0x00FF_FFFF_FFFF_FFFF))
    }

    pub fn raw(self) -> u64 {
        self.0
    }
}

/// One tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Surface {
    id: SurfaceId,
    kind: SurfaceKind,
    title: String,
    dirty: bool,
    /// The zone this tab has been placed in, when it was placed explicitly.
    ///
    /// `None` means "wherever its dock projects to", which is what every tab saved before
    /// zones existed carries: the stage row and the bottom row still take those tabs, so an
    /// older record comes back in the same places.
    zone: Option<crate::terminal::zones::ZoneId>,
}

impl Surface {
    pub fn new(id: SurfaceId, kind: SurfaceKind, title: impl Into<String>) -> Self {
        Self {
            id,
            kind,
            title: title.into(),
            dirty: false,
            zone: None,
        }
    }

    pub fn open(kind: SurfaceKind, title: impl Into<String>) -> Self {
        Self::new(SurfaceId::next(), kind, title)
    }

    pub fn id(&self) -> SurfaceId {
        self.id
    }

    pub fn kind(&self) -> SurfaceKind {
        self.kind
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn set_dirty(&mut self, dirty: bool) {
        self.dirty = dirty;
    }

    pub fn set_title(&mut self, title: impl Into<String>) {
        self.title = title.into();
    }

    pub fn zone(&self) -> Option<crate::terminal::zones::ZoneId> {
        self.zone
    }

    pub fn set_zone(&mut self, zone: Option<crate::terminal::zones::ZoneId>) {
        self.zone = zone;
    }
}

impl From<&EditorTabChild> for SurfaceKind {
    fn from(child: &EditorTabChild) -> Self {
        match child {
            EditorTabChild::Editor(_) => SurfaceKind::Editor,
            EditorTabChild::DiffEditor(_) => SurfaceKind::Diff,
            EditorTabChild::Settings(_) => SurfaceKind::Settings,
            EditorTabChild::ThemeColorSettings(_) => SurfaceKind::ThemeColorSettings,
            EditorTabChild::Keymap(_) => SurfaceKind::Keymap,
            EditorTabChild::Volt(_, _) => SurfaceKind::Volt,
        }
    }
}

impl Surface {
    /// Build the descriptor for an existing editor tab child.
    ///
    /// Identity is reused from `EditorTabChild::id()`, so the descriptor and the
    /// legacy child always agree on which surface they refer to.
    pub fn from_editor_child(
        child: &EditorTabChild,
        title: impl Into<String>,
    ) -> Self {
        let kind: SurfaceKind = child.into();
        Self::new(SurfaceId::from_parts(kind, child.id()), kind, title)
    }
}

/// Ordered tabs plus the active index for one dock.
///
/// This is the piece `EditorTabData` and `TerminalTabData` collapse into.
#[derive(Clone, Debug)]
pub struct TabStrip {
    dock: Dock,
    tabs: Vec<Surface>,
    active: usize,
}

impl TabStrip {
    pub fn new(dock: Dock) -> Self {
        Self {
            dock,
            tabs: Vec::new(),
            active: 0,
        }
    }

    /// Build a strip from an already-ordered surface list.
    ///
    /// Step 4 projects the legacy tab state into this shape: the legacy container
    /// decides the order and the active index, the strip becomes what the tab bar
    /// renders. An out-of-range active index is clamped rather than panicking, so a
    /// corrupt layout degrades to "last tab focused" instead of crashing.
    pub fn from_ordered(
        dock: Dock,
        surfaces: impl IntoIterator<Item = Surface>,
        active: usize,
    ) -> Self {
        let tabs: Vec<Surface> = surfaces.into_iter().collect();
        let active = if tabs.is_empty() {
            0
        } else {
            active.min(tabs.len() - 1)
        };
        Self { dock, tabs, active }
    }

    pub fn dock(&self) -> Dock {
        self.dock
    }

    pub fn tabs(&self) -> &[Surface] {
        &self.tabs
    }

    pub fn tabs_mut(&mut self) -> &mut [Surface] {
        &mut self.tabs
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    /// Always a valid index into `tabs`, even when the strip is empty.
    pub fn active_index(&self) -> usize {
        self.active
    }

    pub fn active(&self) -> Option<&Surface> {
        self.tabs.get(self.active)
    }

    pub fn index_of(&self, id: SurfaceId) -> Option<usize> {
        self.tabs.iter().position(|surface| surface.id == id)
    }

    pub fn contains(&self, id: SurfaceId) -> bool {
        self.index_of(id).is_some()
    }

    /// Open a surface next to the active tab and focus it, matching how Lapce's
    /// terminal panel already inserts new tabs.
    pub fn push(&mut self, surface: Surface) {
        let index = if self.tabs.is_empty() {
            0
        } else {
            self.active + 1
        };
        self.tabs.insert(index, surface);
        self.active = index;
    }

    pub fn activate(&mut self, id: SurfaceId) -> bool {
        match self.index_of(id) {
            Some(index) => {
                self.active = index;
                true
            }
            None => false,
        }
    }

    pub fn activate_index(&mut self, index: usize) -> bool {
        if index < self.tabs.len() {
            self.active = index;
            true
        } else {
            false
        }
    }

    /// Detach a surface without destroying it.
    ///
    /// Dragging a tab to another dock is `take` here plus `push` there: the
    /// payload (editor buffer, PTY session) is keyed by `SurfaceId` and is never
    /// rebuilt.
    pub fn take(&mut self, id: SurfaceId) -> Option<Surface> {
        let index = self.index_of(id)?;
        let removed = self.tabs.remove(index);

        if self.tabs.is_empty() {
            self.active = 0;
        } else if index < self.active {
            self.active -= 1;
        } else if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        }

        Some(removed)
    }

    pub fn close(&mut self, id: SurfaceId) -> bool {
        self.take(id).is_some()
    }

    pub fn reorder(&mut self, from: usize, to: usize) -> bool {
        if from >= self.tabs.len() || to >= self.tabs.len() || from == to {
            return false;
        }

        let active_id = self.tabs[self.active].id;
        let surface = self.tabs.remove(from);
        self.tabs.insert(to, surface);
        self.active = self.index_of(active_id).unwrap_or(0);
        true
    }

    /// Copy of this strip without the surfaces `present` rejects.
    ///
    /// A `DockSet` decides which dock holds a surface and in what order, while the tab
    /// containers stay authoritative for which surfaces still exist: a terminal closed in
    /// the background leaves its surface in the strip until the next prune. Rendering
    /// therefore goes through this filter — order and dock come from the strip, membership
    /// from the live tabs. If the focused surface is filtered out, focus clamps into the
    /// surviving tabs instead of pointing past the end.
    pub fn filtered(&self, present: impl Fn(SurfaceId) -> bool) -> TabStrip {
        let focused = self.tabs.get(self.active).map(Surface::id);
        let tabs: Vec<Surface> = self
            .tabs
            .iter()
            .filter(|surface| present(surface.id()))
            .cloned()
            .collect();
        let active = if tabs.is_empty() {
            0
        } else {
            match focused.and_then(|id| tabs.iter().position(|s| s.id() == id)) {
                Some(index) => index,
                None => self.active.min(tabs.len() - 1),
            }
        };
        TabStrip {
            dock: self.dock,
            tabs,
            active,
        }
    }

    /// The id focus moves to when cycling, wrapping at both ends.
    ///
    /// `None` for an empty strip, so callers keep their current focus instead of
    /// indexing into nothing.
    pub fn neighbour(&self, forward: bool) -> Option<SurfaceId> {
        if self.tabs.is_empty() {
            return None;
        }
        let next = if forward {
            (self.active + 1) % self.tabs.len()
        } else {
            (self.active + self.tabs.len() - 1) % self.tabs.len()
        };
        Some(self.tabs[next].id)
    }
}

/// How far the bottom dock reaches.
///
/// Roadmap default: the bottom dock spans the stage and the right dock; the scope
/// button narrows it to the stage only without disturbing either strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BottomScope {
    StageAndRight,
    StageOnly,
}

/// One strip per dock — the tab layout a workspace owns.
///
/// This is what Phase 4 renders. Every dock holds the same vocabulary, so a terminal,
/// a file and a diff are all `Surface`s, and relocating one is a `SurfaceId` moving
/// between strips rather than a view being rebuilt.
#[derive(Clone, Debug)]
pub struct DockSet {
    strips: [TabStrip; 4],
    bottom_scope: BottomScope,
}

impl Default for DockSet {
    fn default() -> Self {
        Self::new()
    }
}

impl DockSet {
    pub fn new() -> Self {
        Self {
            strips: Dock::ALL.map(TabStrip::new),
            bottom_scope: BottomScope::StageAndRight,
        }
    }

    pub fn strip(&self, dock: Dock) -> &TabStrip {
        &self.strips[dock.index()]
    }

    pub fn strip_mut(&mut self, dock: Dock) -> &mut TabStrip {
        &mut self.strips[dock.index()]
    }

    /// Which dock currently holds a surface, if any.
    pub fn dock_of(&self, id: SurfaceId) -> Option<Dock> {
        Dock::ALL
            .into_iter()
            .find(|dock| self.strip(*dock).contains(id))
    }

    /// Drop terminal surfaces whose tab no longer exists.
    ///
    /// `TerminalTabInfo` is authoritative for which terminals are open; the dock
    /// strip is a projection. Pruning here keeps a closed tab from retaining a dead
    /// surface without disturbing non-terminal surfaces or the tabs that remain.
    pub fn retain_terminal_surfaces(&mut self, keep: &[SurfaceId]) -> usize {
        let mut removed = 0;
        for dock in Dock::ALL {
            let strip = self.strip_mut(dock);
            let stale: Vec<SurfaceId> = strip
                .tabs()
                .iter()
                .filter(|surface| {
                    surface.kind().is_terminal() && !keep.contains(&surface.id())
                })
                .map(|surface| surface.id())
                .collect();
            for id in stale {
                if strip.close(id) {
                    removed += 1;
                }
            }
        }
        removed
    }

    /// Move a surface to another dock without destroying it.
    ///
    /// Returns false when the surface is unknown or already in the target dock, so a
    /// spurious drop cannot reorder a strip or duplicate a payload.
    pub fn move_surface(&mut self, id: SurfaceId, to: Dock) -> bool {
        let Some(from) = self.dock_of(id) else {
            return false;
        };
        if from == to {
            return false;
        }
        let Some(mut surface) = self.strip_mut(from).take(id) else {
            return false;
        };
        // A new dock is a new projection: the zone the tab carried belonged to where it
        // was, so the dock decides its row again until a drop places it in a zone.
        surface.set_zone(None);
        self.strip_mut(to).push(surface);
        true
    }

    /// The zone a surface was placed in explicitly, if any.
    pub fn zone_of(&self, id: SurfaceId) -> Option<crate::terminal::zones::ZoneId> {
        Dock::ALL.into_iter().find_map(|dock| {
            self.strip(dock)
                .tabs()
                .iter()
                .find(|surface| surface.id() == id)
                .and_then(|surface| surface.zone())
        })
    }

    /// Whether any surface is placed in `zone`.
    pub fn any_in_zone(&self, zone: crate::terminal::zones::ZoneId) -> bool {
        Dock::ALL.into_iter().any(|dock| {
            self.strip(dock)
                .tabs()
                .iter()
                .any(|surface| surface.zone() == Some(zone))
        })
    }

    /// Put a surface in a zone, or clear it (`None`) so its dock projects it again.
    pub fn set_zone(
        &mut self,
        id: SurfaceId,
        zone: Option<crate::terminal::zones::ZoneId>,
    ) -> bool {
        for dock in Dock::ALL {
            if let Some(surface) = self
                .strip_mut(dock)
                .tabs_mut()
                .iter_mut()
                .find(|surface| surface.id() == id)
            {
                surface.set_zone(zone);
                return true;
            }
        }
        false
    }

    /// Move every listed surface that exists into `dock`, leaving the rest alone.
    ///
    /// A whole terminal group changing docks (the panel move commands) is the same
    /// `take` + `push` as `move_surface`, applied to a set. Surfaces are moved in the order
    /// given, so the target strip keeps the tabs' own order; unknown ids and surfaces
    /// already in `dock` are skipped. Returns how many actually moved.
    pub fn move_all(&mut self, ids: &[SurfaceId], to: Dock) -> usize {
        ids.iter()
            .filter(|id| self.move_surface(**id, to))
            .count()
    }

    pub fn bottom_scope(&self) -> BottomScope {
        self.bottom_scope
    }

    pub fn set_bottom_scope(&mut self, scope: BottomScope) {
        self.bottom_scope = scope;
    }

    pub fn toggle_bottom_scope(&mut self) {
        self.bottom_scope = match self.bottom_scope {
            BottomScope::StageAndRight => BottomScope::StageOnly,
            BottomScope::StageOnly => BottomScope::StageAndRight,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terminal(title: &str) -> Surface {
        Surface::open(SurfaceKind::Terminal, title)
    }

    #[test]
    fn moving_a_surface_between_docks_preserves_identity() {
        let mut docks = DockSet::new();
        let term = terminal("bash");
        let id = term.id();
        docks.strip_mut(Dock::Bottom).push(term);

        assert_eq!(docks.dock_of(id), Some(Dock::Bottom));
        assert!(docks.move_surface(id, Dock::Right));

        assert_eq!(docks.dock_of(id), Some(Dock::Right));
        assert!(docks.strip(Dock::Bottom).is_empty());
        let moved = docks.strip(Dock::Right).active().unwrap();
        assert_eq!(moved.id(), id);
        assert_eq!(moved.title(), "bash");
    }

    #[test]
    fn moving_a_surface_to_its_own_dock_or_an_unknown_id_is_a_noop() {
        let mut docks = DockSet::new();
        let term = terminal("bash");
        let id = term.id();
        docks.strip_mut(Dock::Right).push(term);

        assert!(!docks.move_surface(id, Dock::Right));
        assert_eq!(docks.strip(Dock::Right).len(), 1);

        assert!(!docks.move_surface(SurfaceId::from_raw(u64::MAX), Dock::Stage));
        assert!(docks.strip(Dock::Stage).is_empty());
    }

    #[test]
    fn moving_a_whole_group_keeps_the_tab_order_and_leaves_other_surfaces() {
        let mut docks = DockSet::new();
        let (a, b, c) = (terminal("a"), terminal("b"), terminal("c"));
        let ids = [a.id(), b.id(), c.id()];
        docks.strip_mut(Dock::Bottom).push(a);
        docks.strip_mut(Dock::Bottom).push(b);
        docks.strip_mut(Dock::Bottom).push(c);
        let editor = Surface::open(SurfaceKind::Editor, "main.rs");
        let editor_id = editor.id();
        docks.strip_mut(Dock::Stage).push(editor);

        assert_eq!(docks.move_all(&ids, Dock::Right), 3);

        let moved: Vec<_> = docks
            .strip(Dock::Right)
            .tabs()
            .iter()
            .map(|s| s.id())
            .collect();
        assert_eq!(moved, ids);
        assert!(docks.strip(Dock::Bottom).is_empty());
        assert_eq!(docks.dock_of(editor_id), Some(Dock::Stage));
    }

    #[test]
    fn moving_a_group_skips_unknown_ids_and_surfaces_already_in_place() {
        let mut docks = DockSet::new();
        let home = terminal("home");
        let home_id = home.id();
        docks.strip_mut(Dock::Right).push(home);
        let away = terminal("away");
        let away_id = away.id();
        docks.strip_mut(Dock::Bottom).push(away);

        assert_eq!(
            docks.move_all(&[home_id, away_id, SurfaceId::from_raw(u64::MAX)], Dock::Right),
            1
        );
        assert_eq!(docks.strip(Dock::Right).len(), 2);
        assert_eq!(docks.dock_of(away_id), Some(Dock::Right));
        assert_eq!(docks.move_all(&[home_id, away_id], Dock::Right), 0);
    }

    #[test]
    fn cycling_wraps_at_both_ends_and_stops_when_empty() {
        let mut strip = TabStrip::new(Dock::Bottom);
        assert!(strip.neighbour(true).is_none());

        let first = terminal("a");
        let first_id = first.id();
        strip.push(first);
        let second = terminal("b");
        let second_id = second.id();
        strip.push(second);

        assert_eq!(strip.neighbour(true), Some(first_id));
        assert_eq!(strip.neighbour(false), Some(first_id));

        strip.activate_index(0);
        assert_eq!(strip.neighbour(true), Some(second_id));
        assert_eq!(strip.neighbour(false), Some(second_id));
    }

    #[test]
    fn only_the_right_dock_asks_what_to_open() {
        assert_eq!(Dock::Right.add_action(), AddAction::Chooser);
        for dock in [Dock::Rail, Dock::Stage, Dock::Bottom] {
            assert_eq!(dock.add_action(), AddAction::NewTerminal);
        }
    }

    #[test]
    fn retaining_terminal_surfaces_removes_closed_tabs_without_touching_other_kinds() {
        let mut docks = DockSet::new();
        let live = terminal("live");
        let live_id = live.id();
        let stale = terminal("stale");
        let stale_id = stale.id();
        let editor = Surface::open(SurfaceKind::Editor, "main.rs");
        let editor_id = editor.id();

        docks.strip_mut(Dock::Bottom).push(live);
        docks.strip_mut(Dock::Right).push(stale);
        docks.strip_mut(Dock::Stage).push(editor);

        assert_eq!(docks.retain_terminal_surfaces(&[live_id]), 1);
        assert_eq!(docks.dock_of(live_id), Some(Dock::Bottom));
        assert_eq!(docks.dock_of(stale_id), None);
        assert_eq!(docks.dock_of(editor_id), Some(Dock::Stage));
        assert_eq!(docks.retain_terminal_surfaces(&[live_id]), 0);
    }

    #[test]
    fn bottom_scope_toggles_without_touching_either_strip() {
        let mut docks = DockSet::new();
        docks.strip_mut(Dock::Bottom).push(terminal("t"));
        let before = docks.strip(Dock::Bottom).len();

        docks.toggle_bottom_scope();
        assert_eq!(docks.bottom_scope(), BottomScope::StageOnly);
        assert_eq!(docks.strip(Dock::Bottom).len(), before);
        assert_eq!(docks.strip(Dock::Stage).len(), 0);

        docks.toggle_bottom_scope();
        assert_eq!(docks.bottom_scope(), BottomScope::StageAndRight);
    }

    #[test]
    fn editor_children_map_to_surface_kinds_and_reuse_ids() {
        use crate::id::{KeymapId, SettingsId, ThemeColorSettingsId};

        let children = [
            (
                EditorTabChild::Settings(SettingsId::next()),
                SurfaceKind::Settings,
            ),
            (
                EditorTabChild::ThemeColorSettings(ThemeColorSettingsId::next()),
                SurfaceKind::ThemeColorSettings,
            ),
            (
                EditorTabChild::Keymap(KeymapId::next()),
                SurfaceKind::Keymap,
            ),
        ];

        for (child, kind) in children {
            let surface = Surface::from_editor_child(&child, "title");
            assert_eq!(surface.kind(), kind);
            assert_eq!(surface.id(), SurfaceId::from_parts(kind, child.id()));
            assert_eq!(surface.title(), "title");
            assert!(!surface.is_dirty());
        }
    }

    #[test]
    fn from_ordered_clamps_active_index() {
        let surfaces = vec![terminal("a"), terminal("b")];
        let strip = TabStrip::from_ordered(Dock::Right, surfaces, 9);
        assert_eq!(strip.len(), 2);
        assert_eq!(strip.active_index(), 1);
        assert_eq!(strip.active().unwrap().title(), "b");

        let empty = TabStrip::from_ordered(Dock::Right, Vec::new(), 3);
        assert!(empty.is_empty());
        assert_eq!(empty.active_index(), 0);
        assert!(empty.active().is_none());
    }

    #[test]
    fn filtered_keeps_order_and_the_focused_surface() {
        let mut strip = TabStrip::new(Dock::Bottom);
        let a = terminal("a");
        let b = terminal("b");
        let c = terminal("c");
        let (a_id, b_id) = (a.id(), b.id());
        strip.push(a);
        strip.push(b);
        strip.push(c);
        assert!(strip.activate(b_id));

        let kept = strip.filtered(|id| id != a_id);
        let titles: Vec<_> = kept.tabs().iter().map(|s| s.title()).collect();
        assert_eq!(titles, ["b", "c"]);
        assert_eq!(kept.active().unwrap().id(), b_id);
        assert_eq!(kept.dock(), Dock::Bottom);
    }

    #[test]
    fn filtering_out_the_focused_surface_clamps_focus_into_the_survivors() {
        let mut strip = TabStrip::new(Dock::Right);
        let a = terminal("a");
        let b = terminal("b");
        let c = terminal("c");
        let (a_id, b_id, c_id) = (a.id(), b.id(), c.id());
        strip.push(a);
        strip.push(b);
        strip.push(c);
        assert!(strip.activate(b_id));

        let kept = strip.filtered(|id| id != b_id);
        assert_eq!(kept.len(), 2);
        assert!(kept.active_index() < kept.len());
        assert_eq!(kept.active().unwrap().id(), c_id);

        let only_first = strip.filtered(|id| id == a_id);
        assert_eq!(only_first.active().unwrap().id(), a_id);
    }

    #[test]
    fn filtering_everything_out_yields_an_empty_strip() {
        let mut strip = TabStrip::new(Dock::Stage);
        strip.push(terminal("a"));
        strip.push(terminal("b"));

        let empty = strip.filtered(|_| false);
        assert!(empty.is_empty());
        assert_eq!(empty.active_index(), 0);
        assert!(empty.active().is_none());
        assert_eq!(empty.dock(), Dock::Stage);
    }

    #[test]
    fn filtering_with_everything_present_changes_nothing() {
        let mut strip = TabStrip::new(Dock::Rail);
        strip.push(terminal("a"));
        strip.push(terminal("b"));
        let all = strip.filtered(|_| true);

        assert_eq!(all.len(), strip.len());
        assert_eq!(all.active_index(), strip.active_index());
        let before: Vec<_> = strip.tabs().iter().map(|s| s.id()).collect();
        let after: Vec<_> = all.tabs().iter().map(|s| s.id()).collect();
        assert_eq!(before, after);
    }

    #[test]
    fn push_inserts_after_active_and_focuses_new_tab() {
        let mut strip = TabStrip::new(Dock::Stage);
        let a = terminal("a");
        let b = terminal("b");
        let a_id = a.id();
        strip.push(a);
        strip.push(b);
        assert_eq!(strip.active().unwrap().title(), "b");

        let c = terminal("c");
        let c_id = c.id();
        strip.push(c);
        assert!(strip.activate(a_id));
        let d = terminal("d");
        strip.push(d);

        let titles: Vec<_> = strip.tabs().iter().map(|s| s.title()).collect();
        assert_eq!(titles, ["a", "d", "b", "c"]);
        assert_eq!(strip.active().unwrap().title(), "d");
        assert!(strip.contains(c_id));
    }

    #[test]
    fn closing_active_tab_moves_focus_to_neighbour() {
        let mut strip = TabStrip::new(Dock::Bottom);
        let a = terminal("a");
        let b = terminal("b");
        let c = terminal("c");
        let (a_id, b_id) = (a.id(), b.id());
        strip.push(a);
        strip.push(b);
        strip.push(c);

        assert!(strip.activate(a_id));
        assert!(strip.close(a_id));
        assert_eq!(strip.active().unwrap().title(), "b");
        assert!(!strip.contains(a_id));

        assert!(strip.close(b_id));
        assert_eq!(strip.active().unwrap().title(), "c");

        assert!(strip.close(strip.tabs()[0].id()));
        assert!(strip.is_empty());
        assert_eq!(strip.active_index(), 0);
        assert!(strip.active().is_none());
        assert!(!strip.close(a_id));
    }

    #[test]
    fn take_preserves_surface_for_relocation() {
        let mut right = TabStrip::new(Dock::Right);
        let mut file = Surface::open(SurfaceKind::Editor, "main.rs");
        let id = file.id();
        file.set_dirty(true);
        right.push(file);

        let moved = right.take(id).expect("surface should be detached");
        assert!(right.is_empty());
        assert_eq!(moved.id(), id);
        assert_eq!(moved.kind(), SurfaceKind::Editor);
        assert!(moved.is_dirty());

        let mut stage = TabStrip::new(Dock::Stage);
        stage.push(moved);
        assert_eq!(stage.active().unwrap().id(), id);
        assert!(stage.active().unwrap().is_dirty());
    }

    #[test]
    fn reorder_keeps_active_surface_focused() {
        let mut strip = TabStrip::new(Dock::Rail);
        let a = terminal("a");
        let b = terminal("b");
        let c = terminal("c");
        let b_id = b.id();
        strip.push(a);
        strip.push(b);
        strip.push(c);
        assert!(strip.activate(b_id));

        assert!(strip.reorder(0, 2));
        let titles: Vec<_> = strip.tabs().iter().map(|s| s.title()).collect();
        assert_eq!(titles, ["b", "c", "a"]);
        assert_eq!(strip.active().unwrap().id(), b_id);

        assert!(!strip.reorder(0, 9));
        assert!(!strip.reorder(1, 1));
    }

    #[test]
    fn only_right_dock_opens_chooser() {
        assert!(Dock::Right.opens_surface_chooser());
        assert!(!Dock::Stage.opens_surface_chooser());
        assert!(!Dock::Bottom.opens_surface_chooser());
        assert!(!Dock::Rail.opens_surface_chooser());
        assert_eq!(Dock::ALL.len(), 4);
    }

    #[test]
    fn surface_ids_do_not_collide_across_kinds_or_generated_ids() {
        let settings = SurfaceId::from_parts(SurfaceKind::Settings, 1);
        let keymap = SurfaceId::from_parts(SurfaceKind::Keymap, 1);
        assert_ne!(settings, keymap);

        let generated = SurfaceId::next();
        assert_ne!(generated, settings);
        assert_ne!(generated, keymap);
        assert_ne!(generated, SurfaceId::from_parts(SurfaceKind::Editor, 1));
    }

    #[test]
    fn surface_ids_are_unique_and_stable() {
        let a = Surface::open(SurfaceKind::Terminal, "a");
        let b = Surface::open(SurfaceKind::Terminal, "b");
        assert_ne!(a.id(), b.id());
        assert_eq!(a.id(), a.id());
        assert_eq!(SurfaceId::from_raw(7).raw(), 7);
        assert!(SurfaceKind::Terminal.is_terminal());
        assert!(!SurfaceKind::Editor.is_terminal());
    }
}

#[cfg(test)]
mod zone_tests {
    use super::*;
    use crate::terminal::zones::ZoneId;

    #[test]
    fn a_surface_keeps_its_zone_until_it_changes_dock() {
        let mut docks = DockSet::new();
        let surface = Surface::open(SurfaceKind::Terminal, "term");
        let id = surface.id();
        docks.strip_mut(Dock::Bottom).push(surface);

        let zone = ZoneId::next();
        assert!(docks.set_zone(id, Some(zone)));
        assert_eq!(docks.zone_of(id), Some(zone));

        assert!(docks.move_surface(id, Dock::Stage));
        assert_eq!(
            docks.zone_of(id),
            None,
            "a moved tab is projected from its new dock again"
        );

        assert!(!docks.set_zone(SurfaceId::next(), Some(zone)));
    }
}

#[cfg(test)]
mod zone_occupancy_tests {
    use super::*;
    use crate::terminal::zones::ZoneId;

    #[test]
    fn a_zone_knows_whether_any_tab_is_still_in_it() {
        let mut docks = DockSet::new();
        let surface = Surface::open(SurfaceKind::Terminal, "term");
        let id = surface.id();
        docks.strip_mut(Dock::Bottom).push(surface);

        let zone = ZoneId::next();
        assert!(!docks.any_in_zone(zone));
        assert!(docks.set_zone(id, Some(zone)));
        assert!(docks.any_in_zone(zone));
        assert!(docks.set_zone(id, None));
        assert!(
            !docks.any_in_zone(zone),
            "a zone nothing carries is the one that collapses"
        );
    }
}
