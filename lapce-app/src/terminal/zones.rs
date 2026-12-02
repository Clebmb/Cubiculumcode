//! The terminal area's zones, as a split tree.
//!
//! A zone is a tab group with its own tab bar: the stage's row and the bottom row are two
//! of them, and a drop on the edge of one makes another beside it. The tree is what lets
//! every "side by side", "full height on the right" and "join the other row" target fall
//! out of one mechanism instead of six named regions with pairwise rules: a drop either
//! splits a leaf (in `Columns` or `Rows`, before or after it) or lands in one.
//!
//! Ratios are shares of the split's space, kept in the record so a relaunch draws the same
//! shape. Zone ids are session identities: the saved record carries the tree's shape and
//! ratios, and the tab-to-zone record arrives with the renderer that reads it.

use floem::kurbo::{Point, Rect};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};

/// The next id `ZoneId::next` hands out. Restored trees push it forward, so an id read back
/// from a record is never handed out again in this session.
static NEXT_ZONE_ID: AtomicU64 = AtomicU64::new(1);

/// The smallest share one side of a split may take.
pub const MIN_RATIO: f64 = 0.1;

/// Stable identity for one zone.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize,
)]
pub struct ZoneId(u64);

impl ZoneId {
    pub fn next() -> Self {
        Self(NEXT_ZONE_ID.fetch_add(1, Ordering::Relaxed))
    }

    /// Keep a restored id out of `next`'s way.
    ///
    /// Zone identity is saved with the tree, so restoring a record has to reserve the ids
    /// it carries: otherwise the counter starts again at 1 after a relaunch and a split can
    /// hand out an id the restored tree already uses, landing two zones on one identity.
    pub fn reserve(self) {
        NEXT_ZONE_ID.fetch_max(self.0 + 1, Ordering::Relaxed);
    }

    pub fn raw(self) -> u64 {
        self.0
    }
}

/// Which way a split divides the space it occupies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitAxis {
    /// Children side by side, divider vertical: left | right.
    Columns,
    /// Children one above the other, divider horizontal: top / bottom.
    Rows,
}

/// Which side of a zone a new one lands on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitSide {
    /// Left of, or above, the zone being split.
    Before,
    /// Right of, or below, it.
    After,
}

/// One node of the terminal area: a zone, or two areas beside each other.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ZoneNode {
    Leaf(ZoneId),
    Split {
        axis: SplitAxis,
        /// Share of the space the first child takes.
        ratio: f64,
        first: Box<ZoneNode>,
        second: Box<ZoneNode>,
    },
}

/// The terminal area's zone tree for one workspace.
///
/// `root: None` is a window with no terminal area at all, which is what a saved record with
/// every zone closed keeps. An older record has no field at all and restores
/// [`ZoneLayout::default_rows`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ZoneLayout {
    root: Option<ZoneNode>,
}

impl ZoneLayout {
    pub fn empty() -> Self {
        Self::default()
    }

    /// The layout a workspace starts with: the stage's terminal row above the bottom row.
    pub fn default_rows() -> Self {
        Self {
            root: Some(ZoneNode::Split {
                axis: SplitAxis::Rows,
                ratio: 0.5,
                first: Box::new(ZoneNode::Leaf(ZoneId::next())),
                second: Box::new(ZoneNode::Leaf(ZoneId::next())),
            }),
        }
    }

    pub fn root(&self) -> Option<&ZoneNode> {
        self.root.as_ref()
    }

    pub fn is_empty(&self) -> bool {
        self.root.is_none()
    }

    /// Every zone, in drawing order: the first child before the second.
    pub fn leaves(&self) -> Vec<ZoneId> {
        let mut leaves = Vec::new();
        if let Some(root) = self.root.as_ref() {
            collect_leaves(root, &mut leaves);
        }
        leaves
    }

    pub fn contains(&self, zone: ZoneId) -> bool {
        self.leaves().contains(&zone)
    }

    /// Every boundary in the tree that a drag can move, in drawing order.
    ///
    /// The default rows are not in the list: their boundary is where the stage band meets
    /// the bottom dock, and the dock's own divider is what moves it. Everything the tree
    /// cut for itself — a column inside a row, a column beside the area — is here, with the
    /// path a drag writes back through [`ZoneLayout::set_ratio`].
    pub fn dividers(&self, stage: Rect, dock: Rect) -> Vec<ZoneDivider> {
        let mut dividers = Vec::new();
        let Some(root) = self.root.as_ref() else {
            return dividers;
        };
        match root {
            ZoneNode::Split {
                axis: SplitAxis::Rows,
                first,
                second,
                ..
            } => {
                collect_dividers(first, stage, vec![false], &mut dividers);
                collect_dividers(second, dock, vec![true], &mut dividers);
            }
            node => collect_dividers(node, covered_area(stage, dock), Vec::new(), &mut dividers),
        }
        dividers
    }

    /// Move the split at `path` to `ratio`, clamped to what a split may take.
    ///
    /// `path` is what [`ZoneLayout::dividers`] hands out: `false` steps into a first child
    /// and `true` into a second, so a drag writes back to the boundary it started on even
    /// after the tree changed elsewhere.
    pub fn set_ratio(&mut self, path: &[bool], ratio: f64) -> bool {
        let Some(root) = self.root.as_mut() else {
            return false;
        };
        match node_at_mut(root, path) {
            Some(ZoneNode::Split { ratio: current, .. }) => {
                *current = clamp_ratio(ratio);
                true
            }
            _ => false,
        }
    }

    /// Open a full-height column on one side of the whole area, by splitting the root.
    ///
    /// The one split that is not beside a leaf: a column runs the height of the area, so
    /// the new zone takes one side of the root and the existing tree takes the other.
    pub fn split_area(&mut self, side: SplitSide) -> Option<ZoneId> {
        let root = self.root.take()?;
        let zone = ZoneId::next();
        let (first, second) = match side {
            SplitSide::Before => (ZoneNode::Leaf(zone), root),
            SplitSide::After => (root, ZoneNode::Leaf(zone)),
        };
        self.root = Some(ZoneNode::Split {
            axis: SplitAxis::Columns,
            ratio: 0.5,
            first: Box::new(first),
            second: Box::new(second),
        });
        Some(zone)
    }

    /// Which root row a zone sits in: 0 for the root's first child, 1 for its second.
    ///
    /// Only a root that splits on `Rows` has rows. A single leaf, or a root split into
    /// columns, has none — and a caller with no row leaves its tab in the dock it is in,
    /// which is what every tab did before zones.
    pub fn row_of(&self, zone: ZoneId) -> Option<usize> {
        let ZoneNode::Split {
            axis: SplitAxis::Rows,
            first,
            second,
            ..
        } = self.root.as_ref()?
        else {
            return None;
        };
        if contains_zone(first, zone) {
            Some(0)
        } else if contains_zone(second, zone) {
            Some(1)
        } else {
            None
        }
    }

    /// Split `zone` in two, returning the new zone on the requested side.
    ///
    /// The split zone keeps its tabs and the new one starts empty; both take half the
    /// space. `None` when the layout is empty or the zone is not in it.
    pub fn split(
        &mut self,
        zone: ZoneId,
        axis: SplitAxis,
        side: SplitSide,
    ) -> Option<ZoneId> {
        let node = self.root.as_mut()?;
        let new = ZoneId::next();
        split_node(node, zone, axis, side, new).then_some(new)
    }

    /// Take a zone out, giving its space back to its sibling.
    ///
    /// Removing the last zone empties the layout. An unknown id reports false and changes
    /// nothing, so a stale drop never reshapes the area.
    pub fn remove(&mut self, zone: ZoneId) -> bool {
        let Some(node) = self.root.as_mut() else {
            return false;
        };
        if let ZoneNode::Leaf(id) = node {
            if *id == zone {
                self.root = None;
                return true;
            }
            return false;
        }
        remove_node(node, zone)
    }

    /// Clamp every ratio so a hand-edited or older record cannot squeeze a side shut.
    pub fn normalise(&mut self) {
        if let Some(root) = self.root.as_mut() {
            normalise_node(root);
        }
    }

    /// Reserve every id in this tree, so a split after a restore cannot reuse one.
    pub fn reserve_ids(&self) {
        for zone in self.leaves() {
            zone.reserve();
        }
    }
}

/// The window rectangle of every zone, in [`ZoneLayout::leaves`] order.
///
/// The root's two rows are handed the two bands the terminal already has -- the stage's row
/// (`stage`, below the editor) and the bottom row (`dock`) -- so the default two-row layout
/// draws exactly where it always has, and a split inside either row subdivides that band.
/// Any other root shape (a full-height column, or a single zone after the others closed)
/// starts from the area those bands cover, and every split below it is proportional.
///
/// A root that is a row split ignores its stored ratio: the two bands are the authority for
/// those heights, and the existing bottom-dock divider is what resizes them.
pub fn zone_rects(layout: &ZoneLayout, stage: Rect, dock: Rect) -> Vec<Rect> {
    let mut rects = Vec::new();
    let Some(root) = layout.root() else {
        return rects;
    };
    match root {
        ZoneNode::Split {
            axis: SplitAxis::Rows,
            ratio: _,
            first,
            second,
        } => {
            assign_rects(first, stage, &mut rects);
            assign_rects(second, dock, &mut rects);
        }
        node => assign_rects(node, covered_area(stage, dock), &mut rects),
    }
    rects
}

/// The area the two bands cover, ignoring a band that is not measured.
///
/// A band is empty while it holds no group (the stage row with no stage tab, the dock with
/// another panel shown), and a zero rect at the window's origin would drag the area there.
fn covered_area(stage: Rect, dock: Rect) -> Rect {
    let empty = |rect: Rect| rect.width() < 1.0 || rect.height() < 1.0;
    match (empty(stage), empty(dock)) {
        (true, true) => Rect::ZERO,
        (true, false) => dock,
        (false, true) => stage,
        (false, false) => stage.union(dock),
    }
}

fn assign_rects(node: &ZoneNode, rect: Rect, rects: &mut Vec<Rect>) {
    match node {
        ZoneNode::Leaf(_) => rects.push(rect),
        ZoneNode::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let (first_rect, second_rect) = split_rect(rect, *axis, *ratio);
            assign_rects(first, first_rect, rects);
            assign_rects(second, second_rect, rects);
        }
    }
}

/// Cut `rect` in two at `ratio` along `axis`: first child left of or above the second.
fn split_rect(rect: Rect, axis: SplitAxis, ratio: f64) -> (Rect, Rect) {
    let ratio = clamp_ratio(ratio);
    match axis {
        SplitAxis::Columns => {
            let width = rect.width() * ratio;
            let second_x = rect.x0 + width;
            (
                Rect::new(rect.x0, rect.y0, second_x, rect.y1),
                Rect::new(second_x, rect.y0, rect.x1, rect.y1),
            )
        }
        SplitAxis::Rows => {
            let height = rect.height() * ratio;
            let second_y = rect.y0 + height;
            (
                Rect::new(rect.x0, rect.y0, rect.x1, second_y),
                Rect::new(rect.x0, second_y, rect.x1, rect.y1),
            )
        }
    }
}

/// The share a side takes, kept away from both ends of the range.
pub fn clamp_ratio(ratio: f64) -> f64 {
    if ratio.is_finite() {
        ratio.clamp(MIN_RATIO, 1.0 - MIN_RATIO)
    } else {
        0.5
    }
}

/// The share of a zone's width that splits it instead of joining it, on each side.
pub const EDGE_BAND: f64 = 0.3;

/// What a tab dropped at a point inside a zone does there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoneDrop {
    /// The dragged tab joins this zone's tabs.
    Join(ZoneId),
    /// A new zone opens beside this one and takes the dragged tab.
    Split { zone: ZoneId, side: SplitSide },
}

/// Resolve a drop at `point` inside the rectangle `zone` occupies.
///
/// The middle of the rectangle joins the zone; each outer band splits it. That is the whole
/// rule behind the spots a tab can be dragged to: with the default two rows, dropping on
/// the right band of the top row puts a group beside it, dropping on the middle of the
/// bottom row moves the tab down there, and dropping on the left band of either opens a
/// group on that side. A caller that passes a full-height column's rectangle gets the
/// same two splits on that column, and a caller that passes the whole terminal area gets
/// the splits of the area itself.
///
/// Pure and rectangle-driven on purpose: which spot a drop means depends only on the shape
/// the tree already cut, never on how many zones there are.
pub fn zone_drop(rect: Rect, zone: ZoneId, point: Point) -> ZoneDrop {
    let band = rect.width() * EDGE_BAND;
    if point.x < rect.x0 + band {
        ZoneDrop::Split {
            zone,
            side: SplitSide::Before,
        }
    } else if point.x > rect.x1 - band {
        ZoneDrop::Split {
            zone,
            side: SplitSide::After,
        }
    } else {
        ZoneDrop::Join(zone)
    }
}

/// The side a drop on the area's own edge opens a full-height column on, if it is in one.
///
/// The same band rule as [`zone_drop`], applied to the rectangle the whole terminal area
/// occupies: a point in an outer band of that rectangle is a column request, and anything
/// else belongs to whichever zone the point is over.
pub fn area_edge(rect: Rect, point: Point) -> Option<SplitSide> {
    let band = rect.width() * EDGE_BAND;
    if point.x < rect.x0 + band {
        Some(SplitSide::Before)
    } else if point.x > rect.x1 - band {
        Some(SplitSide::After)
    } else {
        None
    }
}

/// The zone under `point`: the first leaf whose rectangle holds it.
///
/// `leaves` and `rects` are in the same order, which is what [`zone_rects`] returns and
/// what [`ZoneLayout::leaves`] lists, so the two can be zipped without a lookup.
pub fn zone_at(leaves: &[ZoneId], rects: &[Rect], point: Point) -> Option<ZoneId> {
    leaves
        .iter()
        .zip(rects)
        .find(|(_, rect)| rect.contains(point))
        .map(|(zone, _)| *zone)
}

/// One boundary between two zones: the line, the space it divides, and the share.
#[derive(Clone, Debug, PartialEq)]
pub struct ZoneDivider {
    /// Where the split sits in the tree: `false` for a first child, `true` for a second.
    pub path: Vec<bool>,
    /// The line itself, `DIVIDER_THICKNESS` across the boundary.
    pub rect: Rect,
    /// The space the two children share, which a drag position maps onto.
    pub extent: Rect,
    pub axis: SplitAxis,
    /// The share of `extent` the first child takes.
    pub ratio: f64,
}

/// How thick a draggable boundary is drawn, and how wide its grab area is.
pub const DIVIDER_THICKNESS: f64 = 4.0;

fn node_at_mut<'a>(node: &'a mut ZoneNode, path: &[bool]) -> Option<&'a mut ZoneNode> {
    match path.split_first() {
        None => Some(node),
        Some((second, rest)) => {
            let ZoneNode::Split {
                first,
                second: node_second,
                ..
            } = node
            else {
                return None;
            };
            if *second {
                node_at_mut(node_second, rest)
            } else {
                node_at_mut(first, rest)
            }
        }
    }
}

fn collect_dividers(node: &ZoneNode, rect: Rect, path: Vec<bool>, out: &mut Vec<ZoneDivider>) {
    let ZoneNode::Split {
        axis,
        ratio,
        first,
        second,
    } = node
    else {
        return;
    };
    let (first_rect, second_rect) = split_rect(rect, *axis, *ratio);
    out.push(ZoneDivider {
        path: path.clone(),
        rect: divider_rect(rect, *axis, *ratio),
        extent: rect,
        axis: *axis,
        ratio: *ratio,
    });
    let mut first_path = path.clone();
    first_path.push(false);
    let mut second_path = path;
    second_path.push(true);
    collect_dividers(first, first_rect, first_path, out);
    collect_dividers(second, second_rect, second_path, out);
}

fn divider_rect(extent: Rect, axis: SplitAxis, ratio: f64) -> Rect {
    let half = DIVIDER_THICKNESS / 2.0;
    match axis {
        SplitAxis::Columns => {
            let x = extent.x0 + extent.width() * clamp_ratio(ratio);
            Rect::new(x - half, extent.y0, x + half, extent.y1)
        }
        SplitAxis::Rows => {
            let y = extent.y0 + extent.height() * clamp_ratio(ratio);
            Rect::new(extent.x0, y - half, extent.x1, y + half)
        }
    }
}

fn contains_zone(node: &ZoneNode, zone: ZoneId) -> bool {
    match node {
        ZoneNode::Leaf(id) => *id == zone,
        ZoneNode::Split { first, second, .. } => {
            contains_zone(first, zone) || contains_zone(second, zone)
        }
    }
}

fn collect_leaves(node: &ZoneNode, leaves: &mut Vec<ZoneId>) {
    match node {
        ZoneNode::Leaf(zone) => leaves.push(*zone),
        ZoneNode::Split {
            axis: _,
            ratio: _,
            first,
            second,
        } => {
            collect_leaves(first, leaves);
            collect_leaves(second, leaves);
        }
    }
}

/// Replace the leaf `zone` with a split of the same zone and `new`.
fn split_node(
    node: &mut ZoneNode,
    zone: ZoneId,
    axis: SplitAxis,
    side: SplitSide,
    new: ZoneId,
) -> bool {
    match node {
        ZoneNode::Leaf(id) if *id == zone => {
            let (first, second) = match side {
                SplitSide::Before => (new, zone),
                SplitSide::After => (zone, new),
            };
            *node = ZoneNode::Split {
                axis,
                ratio: 0.5,
                first: Box::new(ZoneNode::Leaf(first)),
                second: Box::new(ZoneNode::Leaf(second)),
            };
            true
        }
        ZoneNode::Leaf(_) => false,
        ZoneNode::Split {
            axis: _,
            ratio: _,
            first,
            second,
        } => {
            split_node(first.as_mut(), zone, axis, side, new)
                || split_node(second.as_mut(), zone, axis, side, new)
        }
    }
}

/// Remove a leaf below `node`, collapsing its parent split into the surviving sibling.
fn remove_node(node: &mut ZoneNode, zone: ZoneId) -> bool {
    // A direct child that is the zone is replaced by its sibling, so the split goes away
    // rather than staying around with one empty half.
    let mut collapsed = None;
    if let ZoneNode::Split { first, second, .. } = node {
        if matches!(first.as_ref(), ZoneNode::Leaf(id) if *id == zone) {
            collapsed = Some(std::mem::replace(second.as_mut(), ZoneNode::Leaf(zone)));
        } else if matches!(second.as_ref(), ZoneNode::Leaf(id) if *id == zone) {
            collapsed = Some(std::mem::replace(first.as_mut(), ZoneNode::Leaf(zone)));
        }
    }
    if let Some(sibling) = collapsed {
        *node = sibling;
        return true;
    }
    match node {
        ZoneNode::Split { first, second, .. } => {
            remove_node(first.as_mut(), zone) || remove_node(second.as_mut(), zone)
        }
        ZoneNode::Leaf(_) => false,
    }
}

fn normalise_node(node: &mut ZoneNode) {
    if let ZoneNode::Split {
        ratio,
        first,
        second,
        ..
    } = node
    {
        *ratio = clamp_ratio(*ratio);
        normalise_node(first.as_mut());
        normalise_node(second.as_mut());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows() -> ZoneLayout {
        ZoneLayout::default_rows()
    }

    fn axis_and_ratio(layout: &ZoneLayout) -> (SplitAxis, f64) {
        match layout.root() {
            Some(ZoneNode::Split { axis, ratio, .. }) => (*axis, *ratio),
            other => panic!("expected a split root, got {other:?}"),
        }
    }

    #[test]
    fn a_new_layout_is_the_two_rows() {
        let layout = rows();
        assert_eq!(layout.leaves().len(), 2, "a stage row and a bottom row");
        assert_eq!(axis_and_ratio(&layout), (SplitAxis::Rows, 0.5));
        assert!(!layout.is_empty());
        assert_eq!(ZoneLayout::empty().leaves(), Vec::new());
    }

    #[test]
    fn splitting_puts_the_new_zone_on_the_requested_side() {
        let mut layout = rows();
        let top = layout.leaves()[0];
        let bottom = layout.leaves()[1];

        let right = layout
            .split(top, SplitAxis::Columns, SplitSide::After)
            .expect("the top zone is in the layout");
        assert_eq!(layout.leaves(), vec![top, right, bottom]);

        let left = layout
            .split(top, SplitAxis::Columns, SplitSide::Before)
            .expect("the top zone is still in the layout");
        assert_eq!(layout.leaves(), vec![left, top, right, bottom]);
    }

    #[test]
    fn removing_a_zone_gives_its_space_to_its_sibling() {
        let mut layout = rows();
        let top = layout.leaves()[0];
        let bottom = layout.leaves()[1];
        let right = layout.split(top, SplitAxis::Columns, SplitSide::After).unwrap();

        assert!(layout.remove(right));
        assert_eq!(layout.leaves(), vec![top, bottom]);
        assert_eq!(
            axis_and_ratio(&layout),
            (SplitAxis::Rows, 0.5),
            "the row split is what is left, not an empty column split"
        );

        assert!(layout.remove(top));
        assert_eq!(layout.leaves(), vec![bottom]);
        assert_eq!(
            layout.root(),
            Some(&ZoneNode::Leaf(bottom)),
            "a lone zone is the root, not a split with one side"
        );
    }

    #[test]
    fn removing_the_last_zone_empties_the_layout() {
        let mut layout = rows();
        for zone in layout.leaves() {
            assert!(layout.remove(zone));
        }
        assert!(layout.is_empty());
        assert_eq!(layout.leaves(), Vec::new());
        assert!(!layout.remove(ZoneId::next()));
    }

    #[test]
    fn a_zone_outside_the_layout_is_refused() {
        let mut layout = rows();
        let stranger = ZoneId::next();
        assert_eq!(layout.split(stranger, SplitAxis::Rows, SplitSide::After), None);
        assert!(!layout.remove(stranger));
        assert_eq!(layout.leaves().len(), 2);
        assert!(!layout.contains(stranger));
    }

    #[test]
    fn the_tree_round_trips_and_a_missing_field_is_the_two_rows() {
        let mut layout = rows();
        let top = layout.leaves()[0];
        layout.split(top, SplitAxis::Columns, SplitSide::After);

        let json = serde_json::to_string(&layout).unwrap();
        let parsed: ZoneLayout = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.leaves(), layout.leaves());

        // `root: null` is a saved empty area, not a missing field.
        let empty: ZoneLayout = serde_json::from_str(r#"{"root":null}"#).unwrap();
        assert!(empty.is_empty());
    }

    #[test]
    fn reserving_a_restored_tree_keeps_new_ids_clear_of_it() {
        // A record can carry ids the running counter has never reached, which is what a
        // relaunch looks like.
        let layout: ZoneLayout = serde_json::from_str(
            r#"{"root":{"split":{"axis":"rows","ratio":0.5,"first":{"leaf":9000001},"second":{"leaf":9000002}}}}"#,
        )
        .unwrap();
        layout.reserve_ids();
        let fresh = ZoneId::next();
        assert!(
            fresh.raw() > 9000002,
            "a split after a restore must not reuse a restored id, got {}",
            fresh.raw()
        );
        assert!(!layout.contains(fresh));
    }

    fn stage_band() -> Rect {
        Rect::new(300.0, 100.0, 1300.0, 500.0)
    }

    fn dock_band() -> Rect {
        Rect::new(300.0, 700.0, 1300.0, 900.0)
    }

    #[test]
    fn the_default_rows_draw_where_the_two_bands_are() {
        let rects = zone_rects(&rows(), stage_band(), dock_band());
        assert_eq!(rects, vec![stage_band(), dock_band()]);
    }

    #[test]
    fn a_split_inside_a_row_divides_that_band_only() {
        let mut layout = rows();
        let top = layout.leaves()[0];
        layout.split(top, SplitAxis::Columns, SplitSide::After);

        let rects = zone_rects(&layout, stage_band(), dock_band());
        assert_eq!(rects.len(), 3);
        assert_eq!(rects[0], Rect::new(300.0, 100.0, 800.0, 500.0));
        assert_eq!(rects[1], Rect::new(800.0, 100.0, 1300.0, 500.0));
        assert_eq!(rects[2], dock_band(), "the bottom row is untouched");
    }

    #[test]
    fn a_full_height_column_starts_from_the_area_the_bands_cover() {
        let layout: ZoneLayout = serde_json::from_str(
            r#"{"root":{"split":{"axis":"columns","ratio":0.5,"first":{"leaf":1},"second":{"leaf":2}}}}"#,
        )
        .unwrap();
        // The bands cover y 100..900, so the two columns are full height.
        assert_eq!(
            zone_rects(&layout, stage_band(), dock_band()),
            vec![
                Rect::new(300.0, 100.0, 800.0, 900.0),
                Rect::new(800.0, 100.0, 1300.0, 900.0),
            ]
        );
    }

    #[test]
    fn a_lone_zone_takes_both_bands_and_an_empty_layout_draws_nothing() {
        let mut layout = rows();
        let bottom = layout.leaves()[1];
        assert!(layout.remove(layout.leaves()[0]));
        assert_eq!(
            zone_rects(&layout, stage_band(), dock_band()),
            vec![Rect::new(300.0, 100.0, 1300.0, 900.0)],
            "the surviving zone is not left with one band"
        );
        assert!(layout.remove(bottom));
        assert!(zone_rects(&layout, stage_band(), dock_band()).is_empty());
    }

    #[test]
    fn normalise_keeps_a_ratio_off_both_ends() {
        assert_eq!(clamp_ratio(0.5), 0.5);
        assert_eq!(clamp_ratio(0.0), MIN_RATIO);
        assert_eq!(clamp_ratio(1.0), 1.0 - MIN_RATIO);
        assert_eq!(clamp_ratio(f64::NAN), 0.5);

        let mut layout: ZoneLayout =
            serde_json::from_str(r#"{"root":{"split":{"axis":"rows","ratio":0.0,"first":{"leaf":1},"second":{"leaf":2}}}}"#)
                .unwrap();
        layout.normalise();
        assert_eq!(axis_and_ratio(&layout).1, MIN_RATIO);
    }

    #[test]
    fn an_unmeasured_band_is_ignored_by_the_covered_area() {
        let rects = zone_rects(&ZoneLayout::empty(), stage_band(), dock_band());
        assert!(rects.is_empty());
        assert_eq!(covered_area(Rect::ZERO, dock_band()), dock_band());
        assert_eq!(covered_area(stage_band(), Rect::ZERO), stage_band());
        assert_eq!(covered_area(Rect::ZERO, Rect::ZERO), Rect::ZERO);
    }
}

#[cfg(test)]
mod row_tests {
    use super::*;

    #[test]
    fn a_zone_knows_which_row_it_sits_in() {
        let layout = ZoneLayout::default_rows();
        let leaves = layout.leaves();
        assert_eq!(layout.row_of(leaves[0]), Some(0));
        assert_eq!(layout.row_of(leaves[1]), Some(1));
        assert_eq!(layout.row_of(ZoneId::next()), None, "a zone outside the tree");

        // A tree of one zone has no rows: its tab stays in the dock it is in.
        let mut single = ZoneLayout::empty();
        assert_eq!(single.row_of(ZoneId::next()), None);
        single.split(ZoneId::next(), SplitAxis::Rows, SplitSide::Before);
        assert!(single.is_empty() || single.row_of(leaves[0]).is_none());
    }
}

#[cfg(test)]
mod drop_tests {
    use super::*;

    fn area() -> Rect {
        Rect::from_origin_size((0.0, 0.0), (1000.0, 400.0))
    }

    #[test]
    fn the_middle_of_a_zone_joins_it_and_its_edges_split_it() {
        let zone = ZoneId::next();
        let rect = area();
        assert_eq!(
            zone_drop(rect, zone, Point::new(500.0, 200.0)),
            ZoneDrop::Join(zone)
        );
        assert_eq!(
            zone_drop(rect, zone, Point::new(100.0, 200.0)),
            ZoneDrop::Split {
                zone,
                side: SplitSide::Before
            },
            "the left band opens a group on the left"
        );
        assert_eq!(
            zone_drop(rect, zone, Point::new(900.0, 20.0)),
            ZoneDrop::Split {
                zone,
                side: SplitSide::After
            },
            "the right band opens one on the right, wherever in the height it lands"
        );
    }

    #[test]
    fn the_same_rule_answers_for_both_rows() {
        // The two rows the default tree cuts, one above the other.
        let layout = ZoneLayout::default_rows();
        let leaves = layout.leaves();
        let rects = zone_rects(
            &layout,
            Rect::from_origin_size((0.0, 0.0), (800.0, 200.0)),
            Rect::from_origin_size((0.0, 200.0), (800.0, 200.0)),
        );
        let top = zone_at(&leaves, &rects, Point::new(400.0, 100.0));
        let bottom = zone_at(&leaves, &rects, Point::new(400.0, 300.0));
        assert_eq!(top, Some(leaves[0]));
        assert_eq!(bottom, Some(leaves[1]));
        assert_eq!(
            zone_drop(rects[0], leaves[0], Point::new(400.0, 100.0)),
            ZoneDrop::Join(leaves[0]),
            "the middle of the top row takes the tab there"
        );
        assert_eq!(
            zone_drop(rects[1], leaves[1], Point::new(400.0, 300.0)),
            ZoneDrop::Join(leaves[1]),
            "and the middle of the bottom row takes it there"
        );
        assert_eq!(zone_at(&leaves, &rects, Point::new(2000.0, 100.0)), None);
    }
}

#[cfg(test)]
mod area_tests {
    use super::*;

    fn area() -> Rect {
        Rect::from_origin_size((0.0, 0.0), (1000.0, 700.0))
    }

    #[test]
    fn the_areas_own_edges_are_a_column_request() {
        assert_eq!(
            area_edge(area(), Point::new(50.0, 300.0)),
            Some(SplitSide::Before)
        );
        assert_eq!(
            area_edge(area(), Point::new(960.0, 500.0)),
            Some(SplitSide::After)
        );
        assert_eq!(area_edge(area(), Point::new(500.0, 50.0)), None);
    }

    #[test]
    fn a_column_cuts_the_whole_tree_and_takes_one_side() {
        let mut layout = ZoneLayout::default_rows();
        let rows = layout.leaves();
        let column = layout.split_area(SplitSide::After).unwrap();
        let leaves = layout.leaves();
        assert_eq!(leaves.last(), Some(&column), "the column is the far side");
        assert_eq!(&leaves[..2], &rows[..], "the rows keep their order");
        assert_eq!(layout.row_of(column), None, "a column spans both rows");
        assert_eq!(layout.row_of(rows[0]), None, "the root is a column split now");

        let mut layout = ZoneLayout::default_rows();
        let column = layout.split_area(SplitSide::Before).unwrap();
        assert_eq!(layout.leaves().first(), Some(&column));
    }
}

#[cfg(test)]
mod divider_tests {
    use super::*;

    fn bands() -> (Rect, Rect) {
        (
            Rect::from_origin_size((0.0, 0.0), (800.0, 200.0)),
            Rect::from_origin_size((0.0, 200.0), (800.0, 200.0)),
        )
    }

    #[test]
    fn the_default_rows_have_no_boundary_of_their_own() {
        let (stage, dock) = bands();
        let layout = ZoneLayout::default_rows();
        assert!(
            layout.dividers(stage, dock).is_empty(),
            "the stage meets the bottom dock along the dock's own divider"
        );
    }

    #[test]
    fn a_split_zone_gets_a_boundary_a_drag_can_move() {
        let (stage, dock) = bands();
        let mut layout = ZoneLayout::default_rows();
        let zone = layout.leaves()[1];
        let _ = layout.split(zone, SplitAxis::Columns, SplitSide::After);

        let dividers = layout.dividers(stage, dock);
        assert_eq!(dividers.len(), 1);
        let divider = &dividers[0];
        assert_eq!(divider.axis, SplitAxis::Columns);
        assert_eq!(divider.extent, dock, "the split shares that row's band");
        let x = divider.rect.x0 + divider.rect.width() / 2.0;
        assert!((x - 400.0).abs() < 1.0, "the line starts at the half");

        // A drag past the edge stops at the smallest share a side may take.
        assert!(layout.set_ratio(&divider.path, 2.0));
        assert_eq!(layout.dividers(stage, dock)[0].ratio, 1.0 - MIN_RATIO);
        // A path that runs into a leaf, or past the tree, changes nothing.
        assert!(!layout.set_ratio(&[true, true, true], 0.5));
    }

    #[test]
    fn a_column_beside_the_area_gets_its_own_boundary() {
        let (stage, dock) = bands();
        let mut layout = ZoneLayout::default_rows();
        let _ = layout.split_area(SplitSide::Before);
        let dividers = layout.dividers(stage, dock);
        let root = dividers
            .iter()
            .find(|divider| divider.path.is_empty())
            .expect("the root split has a boundary");
        assert_eq!(root.axis, SplitAxis::Columns);
        assert_eq!(
            root.extent,
            stage.union(dock),
            "a column divides the whole area, not one band"
        );
    }
}
