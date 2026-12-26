//! `El::accessibility_subtree`: every update goes through AccessKit's own consumer, which panics
//! on one that breaks its rules, as the platform adapters would.

use std::sync::{Arc, Mutex};

use accesskit::{Action, ActionRequest, Node, NodeId, Rect, Role, TreeId, TreeUpdate};
use accesskit_consumer::Tree;

use super::AccessibilityLink;
use crate::{AccessibilitySource, AccessibilitySubtree, Cx, El, Env, Runtime, SubtreeUpdate, col, el, text};

const PAGE: NodeId = NodeId(1);
const BUTTON: NodeId = NodeId(2);
const LINK: NodeId = NodeId(3);

#[derive(Default)]
struct Said {
    /// Nothing to show yet.
    empty: bool,
    dirty: bool,
    focus: Option<NodeId>,
    label: String,
    fulls: usize,
    asked: usize,
    actions: Vec<(NodeId, Action)>,
    attached: Vec<bool>,
}

#[derive(Default)]
struct Page(Mutex<Said>);

impl AccessibilitySource for Page {
    fn update(&self, full: bool) -> Option<SubtreeUpdate> {
        let mut s = self.0.lock().unwrap();
        s.asked += 1;
        if s.empty || !(full || std::mem::take(&mut s.dirty)) { return None; }
        s.fulls += usize::from(full);
        let node = |role, y: f64, label: &str| {
            let mut n = Node::new(role);
            n.set_label(label);
            n.set_bounds(Rect { x0: 0.0, y0: y, x1: 50.0, y1: y + 10.0 });
            n.add_action(Action::Focus);
            n
        };
        let mut page = node(Role::Document, 0.0, "Page");
        page.set_children([BUTTON, LINK]);
        Some(SubtreeUpdate {
            nodes: vec![(PAGE, page), (BUTTON, node(Role::Button, 10.0, &s.label)), (LINK, node(Role::Link, 20.0, "Link"))],
            root: PAGE,
            focus: s.focus.unwrap_or(PAGE),
            more: false,
        })
    }
    fn action(&self, request: &ActionRequest) {
        self.0.lock().unwrap().actions.push((request.target_node, request.action));
    }
    fn attached(&self, on: bool) { self.0.lock().unwrap().attached.push(on); }
}

#[derive(Default)]
struct State {
    pane: Option<AccessibilitySubtree>,
    /// The key of the element that shows it.
    at: &'static str,
    offset: f32,
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let pane = |key: &'static str| {
        let e = el().key(key).label("Web page").focusable(true).w(200.0).h(100.0).child(text("over it"));
        match &s.pane {
            Some(p) if s.at == key => e.accessibility_subtree(p),
            _ => e,
        }
    };
    col().w(300.0).h(400.0).child(el().w(10.0).h(s.offset)).child(pane("a")).child(pane("b"))
}

struct Changes;
impl accesskit_consumer::TreeChangeHandler for Changes {
    fn node_added(&mut self, _: &accesskit_consumer::NodeRef) {}
    fn node_updated(&mut self, _: &accesskit_consumer::NodeRef, _: &accesskit_consumer::NodeRef) {}
    fn focus_moved(&mut self, _: Option<&accesskit_consumer::NodeRef>, _: Option<&accesskit_consumer::NodeRef>) {}
    fn node_removed(&mut self, _: &accesskit_consumer::NodeRef) {}
}

struct Rig {
    rt: Runtime<State>,
    link: AccessibilityLink,
    tree: Option<Tree>,
    page: Arc<Page>,
    subtree: AccessibilitySubtree,
}

impl Rig {
    fn new(empty: bool) -> Self {
        let page = Arc::new(Page(Mutex::new(Said { empty, label: "Send".into(), ..Said::default() })));
        let subtree = AccessibilitySubtree::new(page.clone());
        let state = State { pane: Some(subtree.clone()), at: "a", offset: 20.0 };
        let mut rt = Runtime::new(state, view, (300.0, 400.0), Env::new(true, 1.0));
        rt.frame(0.0);
        Rig { rt, link: AccessibilityLink::new(), tree: None, page, subtree }
    }

    fn turn(&mut self) -> Vec<TreeUpdate> {
        self.rt.frame(0.0);
        // Past the motion of what moved.
        self.rt.frame(2.0);
        let updates = self.link.service_all(&mut self.rt, "test");
        for u in updates.clone() {
            match &mut self.tree {
                Some(t) => t.update_and_process_changes(u, &mut Changes),
                None => self.tree = Some(Tree::new(u, true)),
            }
        }
        updates
    }

    fn change(&mut self, f: impl FnOnce(&mut State)) -> Vec<TreeUpdate> {
        self.rt.update(|s, _| f(s));
        self.turn()
    }

    fn say(&self, f: impl FnOnce(&mut Said)) {
        let mut s = self.page.0.lock().unwrap();
        s.dirty = true;
        f(&mut s);
    }

    /// The labelled node's bounds in the window, and its nearest visible parent's label.
    fn find(&self, label: &str) -> Option<(Rect, Option<String>)> {
        fn go(n: accesskit_consumer::NodeRef, label: &str) -> Option<(Rect, Option<String>)> {
            if n.label().as_deref() == Some(label) {
                let parent = n.filtered_parent(&accesskit_consumer::common_filter).and_then(|p| p.label());
                return Some((n.bounding_box().unwrap(), parent));
            }
            n.children().find_map(|c| go(c, label))
        }
        go(self.tree.as_ref()?.state().root(), label)
    }

    fn focus(&self) -> Option<String> { self.tree.as_ref()?.state().focus().and_then(|n| n.label()) }

    fn focus_pane(&mut self, key: &'static str) {
        self.rt.update(|_, tx| tx.focus(key, true));
        self.turn();
    }
}

#[test]
fn nothing_is_asked_until_a_client_listens() {
    let mut r = Rig::new(false);
    assert!(r.turn().is_empty());
    {
        let said = r.page.0.lock().unwrap();
        assert_eq!((said.asked, said.attached.len()), (0, 0));
    }
    r.link.activate();
    r.turn();
    assert_eq!(r.page.0.lock().unwrap().attached, [true]);
}

#[test]
fn nodes_show_below_the_element_at_its_place() {
    let mut r = Rig::new(false);
    r.link.activate();
    r.turn();
    assert_eq!(r.find("Page").unwrap().1.as_deref(), Some("Web page"));
    let (b, parent) = r.find("Send").unwrap();
    assert_eq!(parent.as_deref(), Some("Page"));
    assert_eq!((b.x0, b.y0), (0.0, 30.0));
    // The element moves: its graft carries the nodes, which aren't sent again.
    let ups = r.change(|s| s.offset = 60.0);
    assert!(ups.iter().all(|u| u.tree_id == TreeId::ROOT));
    assert_eq!(r.find("Send").unwrap().0.y0, 70.0);
}

#[test]
fn only_news_is_sent_after_the_first_time() {
    let mut r = Rig::new(false);
    r.link.activate();
    r.turn();
    assert!(r.turn().is_empty());
    r.say(|s| s.label = "Sent".into());
    let ups = r.turn();
    assert_eq!(ups.len(), 1);
    assert!(ups[0].tree.is_none());
    assert!(r.find("Sent").is_some() && r.find("Send").is_none());
    assert_eq!(r.page.0.lock().unwrap().fulls, 1);
}

#[test]
fn focus_goes_in_while_the_element_holds_it() {
    let mut r = Rig::new(true);
    r.rt.update(|_, tx| tx.focus("a", true));
    r.link.activate();
    r.turn();
    assert_eq!(r.focus().as_deref(), Some("Web page"), "nothing below it yet");
    r.say(|s| { s.empty = false; s.focus = Some(LINK); });
    r.turn();
    assert_eq!(r.focus().as_deref(), Some("Link"));
    r.say(|s| s.focus = Some(BUTTON));
    r.turn();
    assert_eq!(r.focus().as_deref(), Some("Send"));
    r.focus_pane("b");
    assert_eq!(r.focus().as_deref(), Some("Web page"));
}

#[test]
fn it_leaves_with_its_element_and_moves_to_another() {
    let mut r = Rig::new(false);
    r.link.activate();
    r.focus_pane("a");
    // Focus is in the subtree as it moves away.
    r.change(|s| s.at = "b");
    assert!(r.find("Send").is_some_and(|(b, _)| b.y0 == 130.0));
    assert_eq!(r.focus().as_deref(), Some("Web page"));
    r.change(|s| s.pane = None);
    assert!(r.find("Send").is_none());
    assert_eq!(r.page.0.lock().unwrap().attached, [true, false]);
    // Back again: everything is said again.
    let same = r.subtree.clone();
    r.change(|s| s.pane = Some(same));
    assert!(r.find("Send").is_some());
    assert_eq!(r.page.0.lock().unwrap().fulls, 2);
}

#[test]
fn another_subtree_takes_its_place_under_focus() {
    let mut r = Rig::new(false);
    r.link.activate();
    r.focus_pane("a");
    let other = Arc::new(Page(Mutex::new(Said { label: "Other".into(), focus: Some(BUTTON), ..Said::default() })));
    let next = AccessibilitySubtree::new(other);
    r.change(|s| s.pane = Some(next));
    assert!(r.find("Send").is_none());
    assert_eq!(r.focus().as_deref(), Some("Other"));
}

#[test]
fn actions_reach_the_source_that_owns_the_node() {
    let mut r = Rig::new(false);
    r.link.activate();
    r.turn();
    let id = r.subtree.id();
    let ask = |tree| ActionRequest { action: Action::Click, target_tree: tree, target_node: BUTTON, data: None };
    r.link.queue_action(ask(id));
    r.link.queue_action(ask(TreeId(accesskit::Uuid::from_u128(77))));
    r.turn();
    assert_eq!(r.page.0.lock().unwrap().actions, [(BUTTON, Action::Click)]);
}

#[test]
fn starting_over_and_stopping_are_clean() {
    let mut r = Rig::new(false);
    r.link.activate();
    r.focus_pane("a");
    r.link.activate();
    r.tree = None;
    r.turn();
    assert!(r.find("Send").is_some());
    assert_eq!(r.focus().as_deref(), Some("Page"));
    r.link.deactivate();
    assert!(r.turn().is_empty());
    assert_eq!(r.page.0.lock().unwrap().attached, [true, false]);
}
