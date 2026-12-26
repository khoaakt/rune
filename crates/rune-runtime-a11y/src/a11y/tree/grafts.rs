//! `El::accessibility_subtree`: the nodes of content an app draws itself, sent after the walk's
//! own batch (see `rune_runtime::a11y::batch::graft`). A source is pulled at the end of a host
//! turn, and only while a client listens and its element is in the tree, so it costs nothing
//! otherwise. While the element holds keyboard focus, the source's focused node is the window's.

use rune_a11y::{ActionRequest, Affine, Node as AkNode, NodeId as AkId, Rect as AkRect, Role, TreeId};
use rune_runtime::a11y::batch::{A11yCommitBatch, GraftBatch, GraftOp, GraftStage, local_request, page_id, split_page_id};

use super::{ROOT, element_id};
use crate::a11y_ext::{SemanticHostA11yExt, SemanticViewA11yExt};
use crate::el::AccessibilitySubtree;
use crate::runtime::semantic::SemanticHost;

/// A subtree an element in the tree shows.
struct Attached {
    element: AkId,
    subtree: AccessibilitySubtree,
    /// The tree holds the subtree's nodes, so focus may go into it and updates diff.
    live: bool,
    /// Where the graft was put.
    place: Option<AkRect>,
    root: AkId,
    focus: AkId,
}

impl Drop for Attached {
    fn drop(&mut self) { self.subtree.source().attached(false); }
}

#[derive(Default)]
#[doc(hidden)] pub struct Grafts {
    attached: Vec<Attached>,
    /// The focus the walk found, before it went into a subtree.
    walk_focus: Option<AkId>,
    /// The focus last sent.
    sent_focus: Option<AkId>,
}

impl Grafts {
    /// The walk sends `focus`: where that is, once it has gone into the element's subtree.
    pub(super) fn enter(&mut self, focus: AkId) -> AkId {
        self.walk_focus = Some(focus);
        let to = self.resolve();
        self.sent_focus = Some(to);
        to
    }

    fn resolve(&self) -> AkId {
        let focus = self.walk_focus.unwrap_or(ROOT);
        self.attached.iter().find(|a| a.live && a.element == focus).map_or(focus, |a| a.focus)
    }

    /// The adapter's tree is a new one and holds no subtree.
    pub(super) fn reset(&mut self) {
        for a in &mut self.attached {
            a.live = false;
            a.place = None;
        }
    }

    pub(super) fn is_empty(&self) -> bool { self.attached.is_empty() }
}

fn graft_node(place: AkRect) -> AkNode {
    let mut node = AkNode::new(Role::GenericContainer);
    // Any tree but the window's marks a graft, which readers step over.
    node.set_tree_id(TreeId(1));
    node.set_transform(Affine::translate((place.x0, place.y0)));
    node.set_bounds(AkRect { x0: 0.0, y0: 0.0, x1: place.width(), y1: place.height() });
    node.set_clips_children();
    node
}

/// What the subtrees changed since the last call, to commit in order after the walk's batch.
#[doc(hidden)] pub fn stage(host: &mut SemanticHost<'_>) -> Option<GraftStage> {
    let mut wanted: Vec<(AkId, AccessibilitySubtree)> = Vec::new();
    {
        let view = host.view();
        let tree = view.a11y()?;
        // Nothing goes below an element before the element itself.
        if tree.full { return None; }
        for n in view.nodes() {
            let Some(s) = n.a11y.more.as_deref().and_then(|m| m.subtree.as_ref()) else { continue };
            let id = element_id(n.id);
            if tree.contains_sent(id) && !wanted.iter().any(|(_, w)| w == s) {
                wanted.push((id, s.clone()));
            }
        }
        if wanted.is_empty() && tree.grafts.is_empty() { return None; }
    }
    let tree = host.a11y_mut()?;
    let mut ops: Vec<(AkId, GraftOp)> = Vec::new();
    // What left goes first: a subtree that moved keeps its ids.
    let mut gone = Vec::new();
    for a in &mut tree.grafts.attached {
        let at = wanted.iter().find(|(_, s)| *s == a.subtree).map(|&(id, _)| id);
        if at == Some(a.element) { continue; }
        if std::mem::take(&mut a.live) { ops.push((a.element, GraftOp::Detach)); }
        a.place = None;
        match at {
            Some(id) => a.element = id,
            None => gone.push(a.subtree.id()),
        }
    }
    tree.grafts.attached.retain(|a| !gone.contains(&a.subtree.id()));
    for (element, subtree) in wanted {
        if tree.grafts.attached.iter().any(|a| a.subtree == subtree) { continue; }
        subtree.source().attached(true);
        tree.grafts.attached.push(Attached { element, subtree, live: false, place: None, root: ROOT, focus: ROOT });
    }
    let mut more = false;
    for a in &mut tree.grafts.attached {
        let tag = a.subtree.id();
        // An element whose move is held back until motion rests keeps its place.
        let place = tree.sent_slot_meta.get(&a.element.0).and_then(|m| m.bounds).or(a.place).unwrap_or_default();
        let news = a.subtree.source().update(!a.live);
        let mut nodes = Vec::new();
        if let Some(u) = news {
            more |= u.more;
            let Some(root) = page_id(tag, u.root) else { continue };
            a.root = root;
            a.focus = page_id(tag, u.focus).unwrap_or(root);
            nodes.reserve(u.nodes.len());
            for (id, mut node) in u.nodes {
                let Some(id) = page_id(tag, id) else { continue };
                node.map_ids(|c| page_id(tag, c));
                nodes.push((id, node));
            }
            a.live = true;
        }
        if !a.live { continue; }
        let moved = a.place != Some(place);
        if moved || !nodes.is_empty() {
            a.place = Some(place);
            ops.push((a.element, GraftOp::Update { graft: moved.then(|| graft_node(place)), root: a.root, nodes }));
        }
    }
    let focus = tree.grafts.resolve();
    let focus_moved = tree.grafts.sent_focus != Some(focus);
    let walk_focus = tree.grafts.walk_focus.unwrap_or(ROOT);
    // The focused subtree's nodes go in before the others', so every later batch can name focus.
    ops.sort_by_key(|(element, op)| match op {
        GraftOp::Detach => 0,
        GraftOp::Update { .. } => if *element == walk_focus { 1 } else { 2 },
    });
    let mut batches: Vec<A11yCommitBatch> = ops
        .into_iter()
        .map(|(element, op)| {
            let waits = focus_moved && matches!(op, GraftOp::Detach);
            A11yCommitBatch::Graft(GraftBatch { element, focus: if waits { walk_focus } else { focus }, op })
        })
        .collect();
    if batches.is_empty() && focus_moved { batches.push(A11yCommitBatch::FocusOnly { focus }); }
    if batches.is_empty() && !more { return None; }
    tree.grafts.sent_focus = Some(focus);
    Some(GraftStage { batches, more, shared: tree.shared.clone() })
}

/// Hands an action on a subtree's node to its source. `false`: the node isn't in a subtree.
#[doc(hidden)] pub fn action(host: &mut SemanticHost<'_>, request: &ActionRequest) -> bool {
    let Some((tag, _)) = split_page_id(request.target_node) else { return false };
    if let Some(local) = local_request(request)
        && let Some(a) = host.a11y().and_then(|t| t.grafts.attached.iter().find(|a| a.live && a.subtree.id() & 0xFFFF == tag))
    {
        a.subtree.source().action(&local);
    }
    true
}
