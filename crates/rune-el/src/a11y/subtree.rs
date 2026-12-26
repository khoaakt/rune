//! Content Rune doesn't draw as elements (a web page, a document viewer) in the accessibility
//! tree: the app keeps that content's nodes in an [`AccessibilitySource`] and gives it to the
//! element that shows it ([`El::accessibility_subtree`](crate::El::accessibility_subtree)).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rune_a11y::{ActionRequest, Node, NodeId};

/// What an [`AccessibilitySource`] changed since it was last asked.
pub struct SubtreeUpdate {
    /// The nodes that changed, whole. Each must be reachable from `root` once the update is
    /// applied, and each child it names must be in this update or an earlier one. Ids are the
    /// source's own and hold 47 bits; a node with a larger id is dropped.
    pub nodes: Vec<(NodeId, Node)>,
    /// The subtree's root, the same in every update.
    pub root: NodeId,
    /// The focused node, or `root`.
    pub focus: NodeId,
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

/// An [`AccessibilitySource`] with the identity its nodes keep while the element that shows it
/// is rebuilt or swapped for another. Clones are the same subtree. At most one element of a
/// window shows it at a time; a second one is given none.
#[derive(Clone)]
pub struct AccessibilitySubtree {
    id: u64,
    source: Arc<dyn AccessibilitySource>,
}

impl AccessibilitySubtree {
    /// A new subtree fed by `source`.
    pub fn new(source: Arc<dyn AccessibilitySource>) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        AccessibilitySubtree { id: NEXT.fetch_add(1, Ordering::Relaxed), source }
    }

    /// Its number, unique in this process.
    pub fn id(&self) -> u64 { self.id }

    #[doc(hidden)] pub fn source(&self) -> &dyn AccessibilitySource { &*self.source }
}

impl PartialEq for AccessibilitySubtree {
    fn eq(&self, other: &Self) -> bool { self.id == other.id }
}

impl std::fmt::Debug for AccessibilitySubtree {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.debug_tuple("AccessibilitySubtree").field(&self.id).finish() }
}
