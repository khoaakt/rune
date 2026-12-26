//! Nodes of content an app draws itself (`El::accessibility_subtree`) in the canonical tree.
//!
//! An element that shows a subtree has one more child, its last: a graft node, which readers
//! never meet, that places the subtree and clips it. The subtree's nodes hang below it under
//! ids of their own ([`page_id`]). The incremental walk knows nothing of either; a graft batch
//! follows the walk's batch and owns them.

use rune_a11y::{
    A11yTree as CanonicalTree, ActionData, ActionRequest, BridgeChangeHandler, DetachMode,
    Node as AkNode, NodeId as AkId, TextPosition, TextSelection, TreeTx, UpdateKind,
};
use rune_motion::NodeId;

use super::CommitOutcome;
use crate::runtime::semantic::hooks::Changes;

const SUB: u32 = 16;
/// An element's sub-node id for its graft, the last one.
#[doc(hidden)]
pub const GRAFT: u64 = (1 << SUB) - 1;
/// Marks the id of a node inside a subtree.
const PAGE: u64 = 1 << 63;
const LOCAL: u32 = 47;

/// The graft node of element `id`.
#[inline]
#[doc(hidden)]
pub fn graft_id(id: NodeId) -> AkId {
    AkId((id.0 << SUB) | GRAFT)
}

/// Whether `id` is a node inside a subtree.
#[inline]
#[doc(hidden)]
pub const fn is_page_id(id: u64) -> bool {
    id & PAGE != 0
}

/// Whether `id` is a graft or a node below one: nodes the incremental walk doesn't own.
#[inline]
#[doc(hidden)]
pub const fn is_grafted(id: u64) -> bool {
    is_page_id(id) || id & GRAFT == GRAFT
}

/// The id in the window's tree of subtree `tag`'s node `local`, or `None` when that is too large.
#[inline]
#[doc(hidden)]
pub const fn page_id(tag: u64, local: AkId) -> Option<AkId> {
    if local.0 >> LOCAL != 0 {
        return None;
    }
    Some(AkId(PAGE | ((tag & 0xFFFF) << LOCAL) | local.0))
}

/// `(tag, local id)` of a node inside a subtree.
#[inline]
#[doc(hidden)]
pub const fn split_page_id(id: AkId) -> Option<(u64, AkId)> {
    if !is_page_id(id.0) {
        return None;
    }
    Some(((id.0 >> LOCAL) & 0xFFFF, AkId(id.0 & ((1 << LOCAL) - 1))))
}

/// `request` with the subtree's own ids, or `None` when it names a node outside the subtree.
#[doc(hidden)]
pub fn local_request(request: &ActionRequest) -> Option<ActionRequest> {
    let (tag, target_node) = split_page_id(request.target_node)?;
    let local = |p: TextPosition| {
        split_page_id(p.node)
            .filter(|&(t, _)| t == tag)
            .map(|(_, node)| TextPosition { node, ..p })
    };
    let data = match &request.data {
        Some(ActionData::SetTextSelection(s)) => Some(ActionData::SetTextSelection(TextSelection {
            anchor: local(s.anchor)?,
            focus: local(s.focus)?,
        })),
        other => other.clone(),
    };
    Some(ActionRequest { target_node, data, ..request.clone() })
}

/// What a [`GraftBatch`] does.
#[doc(hidden)]
pub enum GraftOp {
    /// Puts `nodes` into the subtree, and the graft below its element if it isn't there.
    Update {
        /// The graft node, when it is new or moved.
        graft: Option<AkNode>,
        root: AkId,
        nodes: Vec<(AkId, AkNode)>,
    },
    /// Takes the graft and everything below it out.
    Detach,
}

/// One change to a subtree, committed in a transaction of its own.
#[doc(hidden)]
pub struct GraftBatch {
    #[doc(hidden)] pub element: AkId,
    #[doc(hidden)] pub focus: AkId,
    #[doc(hidden)] pub op: GraftOp,
}

#[inline]
fn graft_of(element: AkId) -> AkId {
    AkId(element.0 | GRAFT)
}

/// Keeps `old`'s graft as the last child of the node the walk replaces it with.
pub(super) fn keep_graft(old: &AkNode, id: AkId, node: &mut AkNode) {
    if !is_grafted(id.0) && old.children().last() == Some(&graft_of(id)) && node.children().last() != Some(&graft_of(id)) {
        node.push_child(graft_of(id));
    }
}

fn remove_all(tx: &mut TreeTx<'_>, from: AkId) -> bool {
    let mut stack = vec![from];
    let mut any = false;
    while let Some(id) = stack.pop() {
        if let Some(e) = tx.entry(id) {
            stack.extend(e.node.children().iter().copied().filter(|c| is_page_id(c.0)));
            any |= tx.remove_known(id);
        }
    }
    any
}

/// Writes the element's node again with its graft or without it.
fn relink(tx: &mut TreeTx<'_>, element: AkId, on: bool) -> bool {
    let graft = graft_of(element);
    let Some(e) = tx.entry(element) else { return false };
    if e.node.children().contains(&graft) == on {
        return false;
    }
    let (mut node, print, pass) = (e.node.clone(), e.print, e.pass);
    if on {
        node.push_child(graft);
    } else {
        let kids: Vec<AkId> = node.children().iter().copied().filter(|&c| c != graft).collect();
        node.set_children(kids);
    }
    tx.upsert(element, node, print, pass, false).structure_changed
}

pub(super) fn apply_graft_batch(
    batch: GraftBatch,
    tree: &mut CanonicalTree,
    handler: &mut dyn BridgeChangeHandler,
    mut out_delta: Option<&mut Vec<(AkId, AkNode)>>,
) -> CommitOutcome {
    let GraftBatch { element, focus, op } = batch;
    let id = graft_of(element);
    let mut changes = Changes::default();
    let mode = match op {
        GraftOp::Update { .. } => DetachMode::Auto,
        GraftOp::Detach => DetachMode::Explicit,
    };
    let mut op = Some(op);
    let mut note = |tx: &TreeTx<'_>, id: AkId, changed: bool| {
        if changed && let Some(out) = out_delta.as_deref_mut() && let Some(e) = tx.entry(id) {
            out.push((id, e.node.clone()));
        }
    };
    tree.transact(UpdateKind::Incremental, mode, focus, |tx| match op.take() {
        Some(GraftOp::Update { graft, root, nodes }) => {
            for (id, node) in nodes {
                let up = tx.upsert(id, node, 0, 0, true);
                changes.structure |= up.structure_changed;
                note(tx, id, up.changed);
            }
            if let Some(mut node) = graft {
                node.set_children(vec![root]);
                let up = tx.upsert(id, node, 0, 0, true);
                changes.structure |= up.structure_changed;
                changes.moved |= up.moved;
                note(tx, id, up.changed);
            }
            changes.structure |= relink(tx, element, true);
        }
        Some(GraftOp::Detach) => {
            changes.structure |= relink(tx, element, false);
            changes.structure |= remove_all(tx, id);
        }
        None => {}
    }, handler);
    CommitOutcome { changes, ..CommitOutcome::default() }
}
