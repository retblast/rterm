//! Stable identities and the recursive split tree for one workspace.

use crate::layout::{SplitAxis, TreeNode};
use std::sync::atomic::{AtomicU64, Ordering};

/// The width of the draggable gap between split panes.
pub(super) const SPLIT_GAP: f32 = 8.;
/// The smallest practical pane width in a narrow window.
pub(super) const MIN_PANE_WIDTH: f32 = 64.;
/// The smallest practical pane height in a short window.
pub(super) const MIN_PANE_HEIGHT: f32 = 32.;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

macro_rules! stable_id {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub(super) struct $name(u64);

        impl $name {
            pub(super) fn next() -> Self {
                Self(NEXT_ID.fetch_add(1, Ordering::Relaxed))
            }

            pub(super) fn value(self) -> u64 {
                self.0
            }
        }
    };
}

stable_id!(WindowId);
stable_id!(TabId);
stable_id!(PaneId);
stable_id!(SplitId);

/// The axis of one split branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Axis {
    /// Side-by-side panes.
    Columns,
    /// Stacked panes.
    Rows,
}

impl Axis {
    /// The opposite axis.
    pub(super) fn flipped(self) -> Self {
        match self {
            Axis::Columns => Axis::Rows,
            Axis::Rows => Axis::Columns,
        }
    }
}

/// The direction used for keyboard focus movement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FocusDirection {
    /// Move toward the left edge.
    Left,
    /// Move toward the right edge.
    Right,
    /// Move toward the top edge.
    Up,
    /// Move toward the bottom edge.
    Down,
}

/// A recursive split tree. Every leaf refers to one live pane.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum SplitTree {
    /// One pane.
    Leaf(PaneId),
    /// Two child trees separated by a draggable divider.
    Branch {
        /// The stable identity of this branch.
        id: SplitId,
        /// The branch axis.
        axis: Axis,
        /// The first child's share of the available space.
        ratio: f32,
        /// The first child tree.
        first: Box<SplitTree>,
        /// The second child tree.
        second: Box<SplitTree>,
    },
}

fn build_layout_node(
    index: usize,
    nodes: &[TreeNode],
    leaves: &[PaneId],
    next_leaf: &mut usize,
    marks: &mut [u8],
) -> Option<SplitTree> {
    let node = nodes.get(index)?;
    if marks.get(index).copied().unwrap_or(2) != 0 {
        return None;
    }
    marks[index] = 1;
    let tree = match node {
        TreeNode::Leaf { pane } => {
            if *pane != *next_leaf {
                return None;
            }
            let pane = *leaves.get(*pane)?;
            *next_leaf += 1;
            SplitTree::Leaf(pane)
        }
        TreeNode::Branch {
            axis,
            ratio,
            first,
            second,
        } => {
            let first = build_layout_node(*first, nodes, leaves, next_leaf, marks)?;
            let second = build_layout_node(*second, nodes, leaves, next_leaf, marks)?;
            SplitTree::Branch {
                id: SplitId::next(),
                axis: match axis {
                    SplitAxis::Columns => Axis::Columns,
                    SplitAxis::Rows => Axis::Rows,
                },
                ratio: ratio.clamp(0.05, 0.95),
                first: Box::new(first),
                second: Box::new(second),
            }
        }
    };
    marks[index] = 2;
    Some(tree)
}

impl SplitTree {
    /// Builds a branch with two child trees.
    pub(super) fn branch(axis: Axis, first: SplitTree, second: SplitTree) -> Self {
        Self::Branch {
            id: SplitId::next(),
            axis,
            ratio: 0.5,
            first: Box::new(first),
            second: Box::new(second),
        }
    }

    /// Returns every pane in tree order.
    pub(super) fn leaves(&self) -> Vec<PaneId> {
        let mut leaves = Vec::new();
        self.collect_leaves(&mut leaves);
        leaves
    }

    /// Converts the tree to the versioned layout representation.
    pub(super) fn layout_nodes(&self) -> Vec<TreeNode> {
        let mut nodes = Vec::new();
        let mut next_leaf = 0;
        self.collect_layout_nodes(&mut nodes, &mut next_leaf);
        nodes
    }

    fn collect_layout_nodes(&self, nodes: &mut Vec<TreeNode>, next_leaf: &mut usize) {
        match self {
            Self::Leaf(_) => {
                nodes.push(TreeNode::Leaf { pane: *next_leaf });
                *next_leaf += 1;
            }
            Self::Branch {
                axis,
                ratio,
                first,
                second,
                ..
            } => {
                let index = nodes.len();
                nodes.push(TreeNode::Branch {
                    axis: match axis {
                        Axis::Columns => SplitAxis::Columns,
                        Axis::Rows => SplitAxis::Rows,
                    },
                    ratio: *ratio,
                    first: 0,
                    second: 0,
                });
                let first_index = nodes.len();
                first.collect_layout_nodes(nodes, next_leaf);
                let second_index = nodes.len();
                second.collect_layout_nodes(nodes, next_leaf);
                if let TreeNode::Branch { first, second, .. } = &mut nodes[index] {
                    *first = first_index;
                    *second = second_index;
                }
            }
        }
    }

    /// Rebuilds a tree from the versioned layout representation.
    pub(super) fn from_layout_nodes(nodes: &[TreeNode], leaves: &[PaneId]) -> Option<Self> {
        let mut marks = vec![0u8; nodes.len()];
        let mut next_leaf = 0;
        let tree = build_layout_node(0, nodes, leaves, &mut next_leaf, &mut marks)?;
        (next_leaf == leaves.len() && marks.iter().all(|mark| *mark == 2)).then_some(tree)
    }

    fn collect_leaves(&self, leaves: &mut Vec<PaneId>) {
        match self {
            Self::Leaf(pane) => leaves.push(*pane),
            Self::Branch { first, second, .. } => {
                first.collect_leaves(leaves);
                second.collect_leaves(leaves);
            }
        }
    }

    /// Returns true when the tree contains the pane.
    pub(super) fn contains(&self, pane: PaneId) -> bool {
        match self {
            Self::Leaf(candidate) => *candidate == pane,
            Self::Branch { first, second, .. } => first.contains(pane) || second.contains(pane),
        }
    }

    /// Replaces one leaf with another tree.
    pub(super) fn replace_leaf(&mut self, target: PaneId, replacement: SplitTree) -> bool {
        match self {
            Self::Leaf(pane) if *pane == target => {
                *self = replacement;
                true
            }
            Self::Leaf(_) => false,
            Self::Branch { first, second, .. } => {
                first.replace_leaf(target, replacement.clone())
                    || second.replace_leaf(target, replacement)
            }
        }
    }

    /// Returns the nearest ancestor branch of a pane.
    pub(super) fn nearest_branch(&self, target: PaneId) -> Option<SplitId> {
        match self {
            Self::Leaf(_) => None,
            Self::Branch {
                id, first, second, ..
            } => {
                if first.contains(target) {
                    first.nearest_branch(target).or(Some(*id))
                } else if second.contains(target) {
                    second.nearest_branch(target).or(Some(*id))
                } else {
                    None
                }
            }
        }
    }

    /// Returns the axis of one branch.
    pub(super) fn branch_axis(&self, id: SplitId) -> Option<Axis> {
        match self {
            Self::Leaf(_) => None,
            Self::Branch {
                id: branch,
                axis,
                first,
                second,
                ..
            } => {
                if *branch == id {
                    Some(*axis)
                } else {
                    first.branch_axis(id).or_else(|| second.branch_axis(id))
                }
            }
        }
    }

    /// Changes the ratio of one branch.
    pub(super) fn set_branch_ratio(&mut self, id: SplitId, ratio: f32) -> bool {
        match self {
            Self::Leaf(_) => false,
            Self::Branch {
                id: branch,
                ratio: current,
                first,
                second,
                ..
            } => {
                if *branch == id {
                    *current = ratio.clamp(0.05, 0.95);
                    true
                } else {
                    first.set_branch_ratio(id, ratio) || second.set_branch_ratio(id, ratio)
                }
            }
        }
    }

    /// Returns a pane in the sibling subtree.
    ///
    /// The search follows the deepest branch that contains the target. This
    /// keeps peer focus local in a mixed tree.
    pub(super) fn peer_leaf(&self, target: PaneId) -> Option<PaneId> {
        match self {
            Self::Leaf(_) => None,
            Self::Branch { first, second, .. } => {
                if first.contains(target) {
                    first
                        .peer_leaf(target)
                        .or_else(|| second.leaves().first().copied())
                } else if second.contains(target) {
                    second
                        .peer_leaf(target)
                        .or_else(|| first.leaves().first().copied())
                } else {
                    None
                }
            }
        }
    }

    /// Removes a leaf and collapses its parent branch.
    pub(super) fn remove_leaf(&mut self, target: PaneId) -> LeafRemoval {
        match self {
            Self::Leaf(pane) if *pane == target => LeafRemoval::Removed,
            Self::Leaf(_) => LeafRemoval::Missing,
            Self::Branch { first, second, .. } => {
                let direct_first = matches!(first.as_ref(), Self::Leaf(pane) if *pane == target);
                let direct_second = matches!(second.as_ref(), Self::Leaf(pane) if *pane == target);
                if direct_first {
                    let replacement =
                        std::mem::replace(second, Box::new(Self::Leaf(PaneId::next())));
                    *self = *replacement;
                    LeafRemoval::Kept
                } else if direct_second {
                    let replacement =
                        std::mem::replace(first, Box::new(Self::Leaf(PaneId::next())));
                    *self = *replacement;
                    LeafRemoval::Kept
                } else {
                    match first.remove_leaf(target) {
                        LeafRemoval::Kept => LeafRemoval::Kept,
                        LeafRemoval::Removed => LeafRemoval::Kept,
                        LeafRemoval::Missing => second.remove_leaf(target),
                    }
                }
            }
        }
    }

    /// Detaches one branch and returns its second child.
    ///
    /// The first child replaces the branch in place. The caller can add
    /// the returned tree as an independent group. No pane is discarded.
    pub(super) fn detach_branch(&mut self, id: SplitId) -> Option<SplitTree> {
        match self {
            Self::Leaf(_) => None,
            Self::Branch {
                id: branch,
                first,
                second,
                ..
            } => {
                if *branch == id {
                    let first = std::mem::replace(first, Box::new(Self::Leaf(PaneId::next())));
                    let second = std::mem::replace(second, Box::new(Self::Leaf(PaneId::next())));
                    *self = *first;
                    Some(*second)
                } else {
                    first.detach_branch(id).or_else(|| second.detach_branch(id))
                }
            }
        }
    }
}

/// One notebook tab and the split tree that it owns.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct PaneGroup {
    /// The stable notebook tab identity.
    pub(super) id: TabId,
    /// The recursive pane layout.
    pub(super) tree: SplitTree,
    /// The pane that receives focus when this group is selected again.
    pub(super) focused: PaneId,
}

impl PaneGroup {
    /// Creates a group with one pane.
    pub(super) fn new(id: TabId, pane: PaneId) -> Self {
        Self {
            id,
            tree: SplitTree::Leaf(pane),
            focused: pane,
        }
    }

    /// Returns true when the group contains the pane.
    pub(super) fn contains(&self, pane: PaneId) -> bool {
        self.tree.contains(pane)
    }

    /// Returns every pane in tree order.
    pub(super) fn leaves(&self) -> Vec<PaneId> {
        self.tree.leaves()
    }

    /// Stores the focused pane if it belongs to this group.
    pub(super) fn focus(&mut self, pane: PaneId) {
        if self.contains(pane) {
            self.focused = pane;
        }
    }

    /// Splits one leaf and gives focus to the new pane.
    pub(super) fn split_at(&mut self, target: PaneId, axis: Axis, pane: PaneId) -> bool {
        if !self.contains(target) || self.contains(pane) {
            return false;
        }
        let branch = SplitTree::branch(axis, SplitTree::Leaf(target), SplitTree::Leaf(pane));
        if !self.tree.replace_leaf(target, branch) {
            return false;
        }
        self.focused = pane;
        true
    }

    /// Removes one pane and keeps the saved focus valid.
    pub(super) fn remove(&mut self, target: PaneId) -> LeafRemoval {
        let removal = self.tree.remove_leaf(target);
        if removal == LeafRemoval::Kept && self.focused == target {
            self.focused = self.tree.leaves().first().copied().unwrap_or(target);
        }
        removal
    }

    /// Detaches one branch into a new group.
    ///
    /// The first child stays in this group. The second child becomes the
    /// returned tree. The returned pane receives focus in the new group.
    pub(super) fn detach_branch(&mut self, id: SplitId) -> Option<(SplitTree, PaneId)> {
        let detached = self.tree.detach_branch(id)?;
        let focused = if detached.contains(self.focused) {
            self.focused
        } else {
            detached.leaves().first().copied().unwrap_or(self.focused)
        };
        if !self.tree.contains(self.focused)
            && let Some(first) = self.tree.leaves().first().copied()
        {
            self.focused = first;
        }
        Some((detached, focused))
    }
}

/// Moves one notebook group by a signed number of positions.
pub(super) fn move_group(groups: &mut Vec<PaneGroup>, group: TabId, offset: isize) -> bool {
    let Some(index) = groups.iter().position(|candidate| candidate.id == group) else {
        return false;
    };
    let target = index as isize + offset;
    if target < 0 || target >= groups.len() as isize {
        return false;
    }
    let item = groups.remove(index);
    groups.insert(target as usize, item);
    true
}

/// Moves a dragged group before the drop target.
pub(super) fn reorder_group(groups: &mut Vec<PaneGroup>, dragged: TabId, target: TabId) -> bool {
    if dragged == target {
        return false;
    }
    let Some(from) = groups.iter().position(|group| group.id == dragged) else {
        return false;
    };
    let Some(to) = groups.iter().position(|group| group.id == target) else {
        return false;
    };
    let group = groups.remove(from);
    let to = if from < to { to - 1 } else { to };
    groups.insert(to, group);
    true
}

/// The reversible zoom state for the active workspace.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct PaneZoom {
    pane: Option<PaneId>,
    return_focus: Option<PaneId>,
}

impl PaneZoom {
    /// Returns the zoomed pane.
    pub(super) fn pane(self) -> Option<PaneId> {
        self.pane
    }

    /// Returns true when one pane is zoomed.
    pub(super) fn is_zoomed(self) -> bool {
        self.pane.is_some()
    }

    /// Zooms one pane and saves the pane that should regain focus.
    pub(super) fn enter(&mut self, pane: PaneId, return_focus: PaneId) {
        self.pane = Some(pane);
        self.return_focus = Some(return_focus);
    }

    /// Leaves zoom and returns the saved focus target.
    pub(super) fn leave(&mut self) -> Option<PaneId> {
        let pane = self.pane.take()?;
        Some(self.return_focus.take().unwrap_or(pane))
    }

    /// Cancels zoom without changing focus.
    pub(super) fn clear(&mut self) {
        self.pane = None;
        self.return_focus = None;
    }
}

/// The action required before a live pane or group can close.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ClosePlan {
    /// Close the pane or group.
    Close,
    /// Ask the user before closing a busy session.
    Confirm,
    /// Close the window because it contains no other pane.
    CloseWindow,
}

/// Chooses the close action for one pane.
pub(super) fn pane_close_plan(total_panes: usize, busy: bool) -> ClosePlan {
    if busy {
        ClosePlan::Confirm
    } else if total_panes <= 1 {
        ClosePlan::CloseWindow
    } else {
        ClosePlan::Close
    }
}

/// Chooses the close action for one notebook group.
pub(super) fn group_close_plan(total_panes: usize, group_panes: usize, busy: bool) -> ClosePlan {
    if busy {
        ClosePlan::Confirm
    } else if total_panes <= group_panes {
        ClosePlan::CloseWindow
    } else {
        ClosePlan::Close
    }
}

/// The result of removing a leaf from a tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LeafRemoval {
    /// The leaf was the whole tree.
    Removed,
    /// The tree remains, with one parent branch collapsed.
    Kept,
    /// The pane was not present.
    Missing,
}

/// A rectangle in window coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Rect {
    /// The left edge.
    pub(super) x: f32,
    /// The top edge.
    pub(super) y: f32,
    /// The rectangle width.
    pub(super) width: f32,
    /// The rectangle height.
    pub(super) height: f32,
}

impl Rect {
    /// The right edge.
    pub(super) fn right(self) -> f32 {
        self.x + self.width
    }

    /// The bottom edge.
    pub(super) fn bottom(self) -> f32 {
        self.y + self.height
    }

    /// The horizontal centre.
    pub(super) fn center_x(self) -> f32 {
        self.x + self.width / 2.
    }

    /// The vertical centre.
    pub(super) fn center_y(self) -> f32 {
        self.y + self.height / 2.
    }
}

/// The measured layout of one split branch.
#[derive(Clone, Copy, Debug)]
pub(super) struct BranchLayout {
    /// The branch identity.
    pub(super) id: SplitId,
    /// The branch axis.
    pub(super) axis: Axis,
    /// The complete branch bounds.
    pub(super) bounds: Rect,
    /// The first child bounds.
    pub(super) first: Rect,
}

/// The measured layout of one split tree.
#[derive(Clone, Debug, Default)]
pub(super) struct TreeLayout {
    /// Every visible pane and its bounds.
    pub(super) panes: Vec<(PaneId, Rect)>,
    /// Every visible branch and its bounds.
    pub(super) branches: Vec<BranchLayout>,
}

impl TreeLayout {
    /// Returns the bounds of one pane.
    pub(super) fn pane(&self, pane: PaneId) -> Option<Rect> {
        self.panes
            .iter()
            .find(|(candidate, _)| *candidate == pane)
            .map(|(_, bounds)| *bounds)
    }

    /// Returns the layout of one branch.
    pub(super) fn branch(&self, id: SplitId) -> Option<BranchLayout> {
        self.branches.iter().find(|branch| branch.id == id).copied()
    }
}

/// Clamps a ratio so both panes keep their minimum size when possible.
pub(super) fn clamp_ratio(axis: Axis, extent: f32, ratio: f32) -> f32 {
    let available = (extent - SPLIT_GAP).max(0.);
    if available == 0. {
        return 0.5;
    }
    let minimum = match axis {
        Axis::Columns => MIN_PANE_WIDTH,
        Axis::Rows => MIN_PANE_HEIGHT,
    };
    if available < minimum * 2. {
        return 0.5;
    }
    // Keep a small floating-point margin when both panes have enough room
    // for it. At the exact minimum, an even split is the only valid ratio.
    if available >= minimum * 2. + 1. {
        let lower = (minimum + 0.5) / available;
        ratio.clamp(lower, 1. - lower)
    } else {
        let lower = minimum / available;
        ratio.clamp(lower, 1. - lower)
    }
}

/// Computes the pane and branch bounds for a tree.
pub(super) fn layout_tree(tree: &SplitTree, bounds: Rect) -> TreeLayout {
    let mut layout = TreeLayout::default();
    layout_tree_into(tree, bounds, &mut layout);
    layout
}

fn layout_tree_into(tree: &SplitTree, bounds: Rect, layout: &mut TreeLayout) {
    match tree {
        SplitTree::Leaf(pane) => layout.panes.push((*pane, bounds)),
        SplitTree::Branch {
            id,
            axis,
            ratio,
            first,
            second,
        } => {
            let extent = match axis {
                Axis::Columns => bounds.width,
                Axis::Rows => bounds.height,
            };
            let effective = clamp_ratio(*axis, extent, *ratio);
            let available = (extent - SPLIT_GAP).max(0.);
            let first_size = available * effective;
            let (first_bounds, second_bounds) = match axis {
                Axis::Columns => (
                    Rect {
                        x: bounds.x,
                        y: bounds.y,
                        width: first_size,
                        height: bounds.height,
                    },
                    Rect {
                        x: bounds.x + first_size + SPLIT_GAP,
                        y: bounds.y,
                        width: available - first_size,
                        height: bounds.height,
                    },
                ),
                Axis::Rows => (
                    Rect {
                        x: bounds.x,
                        y: bounds.y,
                        width: bounds.width,
                        height: first_size,
                    },
                    Rect {
                        x: bounds.x,
                        y: bounds.y + first_size + SPLIT_GAP,
                        width: bounds.width,
                        height: available - first_size,
                    },
                ),
            };
            layout.branches.push(BranchLayout {
                id: *id,
                axis: *axis,
                bounds,
                first: first_bounds,
            });
            layout_tree_into(first, first_bounds, layout);
            layout_tree_into(second, second_bounds, layout);
        }
    }
}

/// Returns the draggable gap for one branch.
pub(super) fn divider_bounds(branch: &BranchLayout) -> Rect {
    match branch.axis {
        Axis::Columns => Rect {
            x: branch.first.right(),
            y: branch.bounds.y,
            width: SPLIT_GAP,
            height: branch.bounds.height,
        },
        Axis::Rows => Rect {
            x: branch.bounds.x,
            y: branch.first.bottom(),
            width: branch.bounds.width,
            height: SPLIT_GAP,
        },
    }
}

/// Returns the nearest pane in one direction.
pub(super) fn directional_target(
    layout: &TreeLayout,
    current: PaneId,
    direction: FocusDirection,
) -> Option<PaneId> {
    let source = layout.pane(current)?;
    let mut best: Option<(f32, f32, usize, PaneId)> = None;
    for (order, (pane, bounds)) in layout.panes.iter().enumerate() {
        if *pane == current {
            continue;
        }
        let (gap, secondary, overlap) = match direction {
            FocusDirection::Left => {
                if bounds.right() > source.x + 0.5 {
                    continue;
                }
                (
                    source.x - bounds.right(),
                    (source.center_y() - bounds.center_y()).abs(),
                    bounds.bottom().min(source.bottom()) - bounds.y.max(source.y),
                )
            }
            FocusDirection::Right => {
                if bounds.x < source.right() - 0.5 {
                    continue;
                }
                (
                    bounds.x - source.right(),
                    (source.center_y() - bounds.center_y()).abs(),
                    bounds.bottom().min(source.bottom()) - bounds.y.max(source.y),
                )
            }
            FocusDirection::Up => {
                if bounds.bottom() > source.y + 0.5 {
                    continue;
                }
                (
                    source.y - bounds.bottom(),
                    (source.center_x() - bounds.center_x()).abs(),
                    bounds.right().min(source.right()) - bounds.x.max(source.x),
                )
            }
            FocusDirection::Down => {
                if bounds.y < source.bottom() - 0.5 {
                    continue;
                }
                (
                    bounds.y - source.bottom(),
                    (source.center_x() - bounds.center_x()).abs(),
                    bounds.right().min(source.right()) - bounds.x.max(source.x),
                )
            }
        };
        if overlap <= 0.5 {
            continue;
        }
        let candidate = (gap.max(0.), secondary, order, *pane);
        if best.is_none_or(|current| candidate < current) {
            best = Some(candidate);
        }
    }
    best.map(|(_, _, _, pane)| pane)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane() -> PaneId {
        PaneId::next()
    }

    #[test]
    fn stable_ids_never_reuse_a_value() {
        let window = WindowId::next();
        let tab = TabId::next();
        let first = PaneId::next();
        let second = PaneId::next();
        assert_ne!(window.value(), tab.value());
        assert_ne!(tab.value(), first.value());
        assert_ne!(first.value(), second.value());
    }

    #[test]
    fn a_mixed_three_level_tree_has_stable_leaves_and_nested_layout() {
        let first = pane();
        let top = pane();
        let middle = pane();
        let bottom = pane();
        let tree = SplitTree::branch(
            Axis::Columns,
            SplitTree::Leaf(first),
            SplitTree::branch(
                Axis::Rows,
                SplitTree::Leaf(top),
                SplitTree::branch(
                    Axis::Columns,
                    SplitTree::Leaf(middle),
                    SplitTree::Leaf(bottom),
                ),
            ),
        );
        assert_eq!(tree.leaves(), [first, top, middle, bottom]);
        let layout = layout_tree(
            &tree,
            Rect {
                x: 0.,
                y: 0.,
                width: 800.,
                height: 600.,
            },
        );
        assert_eq!(layout.panes.len(), 4);
        assert_eq!(layout.branches.len(), 3);
        let first_bounds = layout.pane(first).unwrap();
        let top_bounds = layout.pane(top).unwrap();
        let middle_bounds = layout.pane(middle).unwrap();
        let bottom_bounds = layout.pane(bottom).unwrap();
        assert!(first_bounds.right() < top_bounds.x);
        assert!(top_bounds.bottom() < middle_bounds.y);
        assert!(middle_bounds.right() < bottom_bounds.x);
        assert_eq!(
            directional_target(&layout, top, FocusDirection::Down),
            Some(middle)
        );
        assert_eq!(
            directional_target(&layout, bottom, FocusDirection::Up),
            Some(top)
        );
    }

    #[test]
    fn a_mixed_tree_round_trips_through_the_layout_nodes() {
        let leaves = [pane(), pane(), pane(), pane()];
        let tree = SplitTree::branch(
            Axis::Columns,
            SplitTree::Leaf(leaves[0]),
            SplitTree::branch(
                Axis::Rows,
                SplitTree::Leaf(leaves[1]),
                SplitTree::branch(
                    Axis::Columns,
                    SplitTree::Leaf(leaves[2]),
                    SplitTree::Leaf(leaves[3]),
                ),
            ),
        );
        let nodes = tree.layout_nodes();
        assert_eq!(
            nodes,
            vec![
                TreeNode::Branch {
                    axis: SplitAxis::Columns,
                    ratio: 0.5,
                    first: 1,
                    second: 2,
                },
                TreeNode::Leaf { pane: 0 },
                TreeNode::Branch {
                    axis: SplitAxis::Rows,
                    ratio: 0.5,
                    first: 3,
                    second: 4,
                },
                TreeNode::Leaf { pane: 1 },
                TreeNode::Branch {
                    axis: SplitAxis::Columns,
                    ratio: 0.5,
                    first: 5,
                    second: 6,
                },
                TreeNode::Leaf { pane: 2 },
                TreeNode::Leaf { pane: 3 },
            ]
        );
        let restored = SplitTree::from_layout_nodes(&nodes, &leaves).unwrap();
        assert_eq!(restored.leaves(), leaves);
    }

    #[test]
    fn removing_any_leaf_collapses_only_its_parent() {
        let first = pane();
        let removed = pane();
        let kept = pane();
        let mut tree = SplitTree::branch(
            Axis::Columns,
            SplitTree::Leaf(first),
            SplitTree::branch(Axis::Rows, SplitTree::Leaf(removed), SplitTree::Leaf(kept)),
        );
        assert_eq!(tree.remove_leaf(removed), LeafRemoval::Kept);
        assert_eq!(tree.leaves(), [first, kept]);
        assert_eq!(tree.remove_leaf(kept), LeafRemoval::Kept);
        assert_eq!(tree.leaves(), [first]);
    }

    #[test]
    fn peer_focus_stays_in_the_deepest_sibling_branch() {
        let first = pane();
        let top = pane();
        let bottom = pane();
        let tree = SplitTree::branch(
            Axis::Columns,
            SplitTree::Leaf(first),
            SplitTree::branch(Axis::Rows, SplitTree::Leaf(top), SplitTree::Leaf(bottom)),
        );
        assert_eq!(tree.peer_leaf(top), Some(bottom));
        assert_eq!(tree.peer_leaf(bottom), Some(top));
        assert_eq!(tree.peer_leaf(first), Some(top));
    }

    #[test]
    fn replacing_a_leaf_keeps_the_outer_tree() {
        let first = pane();
        let old = pane();
        let new = pane();
        let mut tree = SplitTree::branch(Axis::Rows, SplitTree::Leaf(first), SplitTree::Leaf(old));
        assert!(tree.replace_leaf(old, SplitTree::Leaf(new)));
        assert_eq!(tree.leaves(), [first, new]);
    }

    #[test]
    fn detaching_a_branch_keeps_both_child_trees() {
        let first = pane();
        let second = pane();
        let third = pane();
        let mut tree = SplitTree::branch(
            Axis::Columns,
            SplitTree::Leaf(first),
            SplitTree::branch(Axis::Rows, SplitTree::Leaf(second), SplitTree::Leaf(third)),
        );
        let branch = tree.nearest_branch(second).unwrap();
        let detached = tree.detach_branch(branch).unwrap();
        assert_eq!(tree.leaves(), [first, second]);
        assert_eq!(detached.leaves(), [third]);
    }

    #[test]
    fn minimum_sizes_bound_dragged_ratios() {
        let ratio = clamp_ratio(Axis::Columns, 228., 0.01);
        assert!(ratio * (228. - SPLIT_GAP) >= MIN_PANE_WIDTH);
        assert!((1. - ratio) * (228. - SPLIT_GAP) >= MIN_PANE_WIDTH);
        let ratio = clamp_ratio(Axis::Rows, 90., 0.99);
        assert!(ratio * (90. - SPLIT_GAP) >= MIN_PANE_HEIGHT);
        assert!((1. - ratio) * (90. - SPLIT_GAP) >= MIN_PANE_HEIGHT);
    }

    #[test]
    fn a_group_keeps_its_identity_and_valid_focus_after_any_leaf_closes() {
        let id = TabId::next();
        let first = pane();
        let second = pane();
        let third = pane();
        let mut group = PaneGroup::new(id, first);
        assert!(group.split_at(first, Axis::Columns, second));
        assert!(group.split_at(second, Axis::Rows, third));
        assert_eq!(group.leaves(), [first, second, third]);
        assert_eq!(group.id, id);

        group.focus(third);
        assert_eq!(group.remove(second), LeafRemoval::Kept);
        assert_eq!(group.leaves(), [first, third]);
        assert_eq!(group.focused, third);
        assert_eq!(group.remove(third), LeafRemoval::Kept);
        assert_eq!(group.leaves(), [first]);
        assert_eq!(group.focused, first);
        assert_eq!(group.remove(first), LeafRemoval::Removed);
        assert_eq!(group.id, id);
    }

    #[test]
    fn moving_a_group_keeps_its_split_tree_ratio_and_focus() {
        let first = pane();
        let second = pane();
        let third = pane();
        let mut group = PaneGroup::new(TabId::next(), first);
        assert!(group.split_at(first, Axis::Columns, second));
        assert!(group.split_at(second, Axis::Rows, third));
        let branch = group.tree.nearest_branch(second).unwrap();
        assert!(group.tree.set_branch_ratio(branch, 0.7));
        group.focus(third);

        let moved = group;
        assert_eq!(moved.leaves(), [first, second, third]);
        assert_eq!(moved.focused, third);
        assert_eq!(moved.tree.branch_axis(branch), Some(Axis::Rows));
        assert_eq!(moved.tree.leaves(), [first, second, third]);
    }

    #[test]
    fn keyboard_and_drag_reorder_keep_the_requested_tab_order() {
        let first = TabId::next();
        let second = TabId::next();
        let third = TabId::next();
        let mut groups = vec![
            PaneGroup::new(first, pane()),
            PaneGroup::new(second, pane()),
            PaneGroup::new(third, pane()),
        ];
        assert!(move_group(&mut groups, second, 1));
        assert_eq!(
            groups.iter().map(|group| group.id).collect::<Vec<_>>(),
            [first, third, second]
        );
        assert!(reorder_group(&mut groups, second, first));
        assert_eq!(
            groups.iter().map(|group| group.id).collect::<Vec<_>>(),
            [second, first, third]
        );
    }

    #[test]
    fn closing_the_last_pane_closes_the_window() {
        assert_eq!(pane_close_plan(1, false), ClosePlan::CloseWindow);
        assert_eq!(group_close_plan(2, 2, false), ClosePlan::CloseWindow);
        assert_eq!(pane_close_plan(2, false), ClosePlan::Close);
    }

    #[test]
    fn a_busy_close_requires_confirmation_before_removing_the_group() {
        assert_eq!(pane_close_plan(2, true), ClosePlan::Confirm);
        assert_eq!(group_close_plan(3, 2, true), ClosePlan::Confirm);
        assert_ne!(ClosePlan::Confirm, ClosePlan::Close);
    }

    #[test]
    fn pane_zoom_restores_saved_focus_without_changing_the_tree() {
        let first = pane();
        let second = pane();
        let mut tree = SplitTree::branch(
            Axis::Columns,
            SplitTree::Leaf(first),
            SplitTree::Leaf(second),
        );
        assert!(tree.set_branch_ratio(tree.nearest_branch(first).unwrap(), 0.7));
        let before = tree.clone();
        let mut zoom = PaneZoom::default();

        zoom.enter(second, first);
        assert_eq!(zoom.pane(), Some(second));
        assert_eq!(tree, before);
        assert_eq!(zoom.leave(), Some(first));
        assert!(!zoom.is_zoomed());
        assert_eq!(tree, before);
    }

    #[test]
    fn a_narrow_tree_uses_an_even_split() {
        let tree = SplitTree::branch(
            Axis::Columns,
            SplitTree::Leaf(pane()),
            SplitTree::Leaf(pane()),
        );
        for width in [80., 120., 135., 136., 228.] {
            let layout = layout_tree(
                &tree,
                Rect {
                    x: 0.,
                    y: 0.,
                    width,
                    height: 80.,
                },
            );
            let branch = layout.branches.first().unwrap();
            assert_eq!(
                branch.first.width,
                branch.bounds.width / 2. - SPLIT_GAP / 2.
            );
            assert!(branch.first.width > 0.);
            assert!(branch.bounds.width - branch.first.width - SPLIT_GAP > 0.);
            if width >= MIN_PANE_WIDTH * 2. + SPLIT_GAP {
                assert!(branch.first.width >= MIN_PANE_WIDTH);
                assert!(branch.bounds.width - branch.first.width - SPLIT_GAP >= MIN_PANE_WIDTH);
            }
        }
    }
}
