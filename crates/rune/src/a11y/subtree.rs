//! Content Rune doesn't draw as elements (a web page, a document viewer) in the accessibility
//! tree: the app keeps that content's nodes in an [`AccessibilitySource`] and gives it to the
//! element that shows it ([`El::accessibility_subtree`](crate::El::accessibility_subtree)).
//!
//! The element gets one more child, an AccessKit graft node, and the source's nodes go through
//! the window's adapter as an AccessKit tree of their own, below the graft. The source is
//! pulled at the end of a host turn, and only while an assistive client listens and the element
//! is in the tree, so it costs nothing otherwise. While the element holds keyboard focus, the
//! source's focused node is the window's.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use accesskit::{ActionRequest, Affine, Node as AkNode, NodeId as AkId, Rect as AkRect, Role, TreeId, TreeInfo, TreeUpdate, Uuid};

use super::tree::{Walk, graft_id, rect};
use crate::runtime::RuntimeCore;

/// What an [`AccessibilitySource`] changed since it was last asked.
pub struct SubtreeUpdate {
    /// The nodes that changed, whole. Each must be reachable from `root` once the update is
    /// applied, and each child it names must be in this update or an earlier one.
    pub nodes: Vec<(AkId, AkNode)>,
    /// The subtree's root, the same in every update.
    pub root: AkId,
    /// The focused node, or `root`.
    pub focus: AkId,
    /// More is waiting than this update holds: ask again shortly.
    pub more: bool,
}

/// The nodes of content an app draws itself. Coordinates are in points from the element's top
/// left corner; the root's transform may say otherwise.
pub trait AccessibilitySource: Send + Sync {
    /// The changes since the last call; with `full`, everything from the root, since nothing
    /// said before is still held. `None`: nothing changed (or, with `full`, nothing to say yet).
    /// Runs on the host's thread at the end of a turn. Wake the window when there is news.
    fn update(&self, full: bool) -> Option<SubtreeUpdate>;
    /// A client asks `request.action` of one of the nodes. Runs on the host's thread.
    fn action(&self, request: &ActionRequest);
    /// The element came into (`true`) or left (`false`) a tree a client listens to.
    fn attached(&self, _on: bool) {}
}

/// An [`AccessibilitySource`] with the identity its tree keeps while the element that shows it
/// is rebuilt or swapped for another. Clones are the same subtree. At most one element of a
/// window shows it at a time; a second one is given none.
#[derive(Clone)]
pub struct AccessibilitySubtree {
    id: TreeId,
    source: Arc<dyn AccessibilitySource>,
}

impl AccessibilitySubtree {
    /// A new subtree fed by `source`.
    pub fn new(source: Arc<dyn AccessibilitySource>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        // Unique among this process's subtrees, and never `TreeId::ROOT` (nil).
        AccessibilitySubtree { id: TreeId(Uuid::from_u64_pair(0x7275_6e65, n)), source }
    }

    /// The tree id its nodes and action requests carry.
    pub fn id(&self) -> TreeId { self.id }
}

impl PartialEq for AccessibilitySubtree {
    fn eq(&self, other: &Self) -> bool { self.id == other.id }
}

impl std::fmt::Debug for AccessibilitySubtree {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.debug_tuple("AccessibilitySubtree").field(&self.id.0).finish() }
}

/// A subtree whose graft node the adapter holds.
pub(super) struct Attached {
    pub(super) subtree: AccessibilitySubtree,
    /// The adapter holds the subtree's nodes too, so focus may go into it and updates diff.
    pub(super) live: bool,
}

impl Attached {
    pub(super) fn new(subtree: AccessibilitySubtree) -> Self {
        subtree.source.attached(true);
        Attached { subtree, live: false }
    }
}

impl Drop for Attached {
    fn drop(&mut self) { self.subtree.source.attached(false); }
}

impl RuntimeCore {
    /// The graft node of element `i`, which shows `subtree`.
    pub(super) fn a11y_graft(&self, i: usize, w: &Walk, subtree: &AccessibilitySubtree) -> (AkId, AkNode) {
        let r = rect(self.paint.drawn[i], w.shift);
        let mut node = AkNode::new(Role::GenericContainer);
        node.set_tree_id(subtree.id);
        node.set_transform(Affine::translate((r.x0, r.y0)));
        node.set_bounds(AkRect { x0: 0.0, y0: 0.0, x1: r.width(), y1: r.height() });
        (graft_id(self.tree.nodes[i].id), node)
    }

    /// The node focus is on while element `i` holds it: its subtree's graft once the adapter has
    /// that subtree (AccessKit refuses focus on a graft with nothing below it).
    pub(super) fn a11y_graft_focus(&self, i: usize) -> Option<AkId> {
        let n = &self.tree.nodes[i];
        let subtree = n.a11y.more.as_deref()?.subtree.as_ref()?;
        let tree = self.host.a11y().filter(|t| !t.full)?;
        tree.subtrees.iter().any(|a| a.live && a.subtree == *subtree).then(|| graft_id(n.id))
    }

    /// What the attached subtrees changed, to send after the tree they are grafted into, and
    /// whether one of them has more waiting.
    pub(super) fn a11y_subtree_updates(&mut self) -> (Vec<TreeUpdate>, bool) {
        let mut out = Vec::new();
        let mut more = false;
        let Some(tree) = self.host.a11y_mut() else { return (out, more) };
        // Nothing below a graft goes out before the graft itself.
        if tree.full || tree.subtrees.is_empty() { return (out, more); }
        let mut began = false;
        for a in &mut tree.subtrees {
            let Some(u) = a.subtree.source.update(!a.live) else { continue };
            more |= u.more;
            began |= !a.live;
            let info = (!a.live).then(|| TreeInfo::new(u.root));
            a.live = true;
            out.push(TreeUpdate { nodes: u.nodes, tree: info, tree_id: a.subtree.id, focus: u.focus });
        }
        // Focus waiting on the element can go into the subtree now.
        if began { tree.look_again(); }
        (out, more)
    }

    /// Hands an action on a subtree's node to its source.
    pub(super) fn a11y_subtree_action(&self, request: &ActionRequest) {
        let Some(tree) = self.host.a11y() else { return };
        if let Some(a) = tree.subtrees.iter().find(|a| a.live && a.subtree.id == request.target_tree) {
            a.subtree.source.action(request);
        }
    }
}
