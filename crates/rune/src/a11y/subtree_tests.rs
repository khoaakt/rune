//! `El::accessibility_subtree`: the canonical tree the platform adapters read, after each turn.

use std::sync::{Arc, Mutex};

use rune_a11y::{Action, ActionRequest, Node, NodeId, NodeRef, Rect, Role, TreeId, common_filter};

#[allow(unused_imports)]
use crate::a11y::a11y_ext::*;
use crate::{AccessibilityLink, AccessibilitySource, AccessibilitySubtree, Cx, El, Env, Runtime, SubtreeUpdate, col, el, text};

const PAGE: NodeId = NodeId(1);
const BUTTON: NodeId = NodeId(2);
const LINK: NodeId = NodeId(3);
const WRAP: NodeId = NodeId(4);

#[derive(Default)]
struct Said {
    /// Nothing to show yet.
    empty: bool,
    dirty: bool,
    focus: Option<NodeId>,
    label: String,
    no_link: bool,
    tall: bool,
    /// The button is in a group of its own.
    wrapped: bool,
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
        let first = if s.wrapped { WRAP } else { BUTTON };
        page.set_children(if s.no_link { vec![first] } else { vec![first, LINK] });
        let mut link = node(Role::Link, 20.0, if s.tall { "Tall" } else { "Link" });
        if s.tall { link.set_bounds(Rect { x0: 0.0, y0: 20.0, x1: 50.0, y1: 900.0 }); }
        let mut nodes = vec![(PAGE, page), (BUTTON, node(Role::Button, 10.0, &s.label))];
        if s.wrapped {
            let mut wrap = node(Role::Group, 10.0, "Wrap");
            wrap.set_children([BUTTON]);
            nodes.push((WRAP, wrap));
        }
        if !s.no_link { nodes.push((LINK, link)); }
        Some(SubtreeUpdate {
            nodes,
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
    note: &'static str,
    gone: bool,
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let pane = |key: &'static str| {
        let e = el().key(key).label("Web page").focusable(true).w(200.0).h(100.0).description_static(s.note);
        match &s.pane {
            Some(p) if s.at == key => e.accessibility_subtree(p),
            _ => e,
        }
    };
    col().w(300.0).h(400.0).child(el().w(10.0).h(s.offset)).children((!s.gone).then(|| pane("a"))).child(pane("b"))
}

struct Rig {
    rt: Runtime<State>,
    link: AccessibilityLink,
    page: Arc<Page>,
    subtree: AccessibilitySubtree,
}

impl Rig {
    fn new(empty: bool) -> Self {
        let page = Arc::new(Page(Mutex::new(Said { empty, label: "Send".into(), ..Said::default() })));
        let subtree = AccessibilitySubtree::new(page.clone());
        let state = State { pane: Some(subtree.clone()), at: "a", offset: 20.0, ..State::default() };
        let mut rt = Runtime::new(state, view, (300.0, 400.0), Env::new(true, 1.0));
        rt.frame(0.0);
        Rig { rt, link: AccessibilityLink::new(), page, subtree }
    }

    /// Whether the window's own nodes changed, and how many nodes the subtrees sent.
    fn turn(&mut self) -> (bool, usize) {
        self.rt.frame(0.0);
        // Past the motion of what moved.
        self.rt.frame(2.0);
        let (walk, grafts) = self.link.service_all(&mut self.rt, "test");
        (walk.is_some(), grafts.len())
    }

    fn change(&mut self, f: impl FnOnce(&mut State)) -> (bool, usize) {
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
        fn go(n: NodeRef<'_>, label: &str) -> Option<(Rect, Option<String>)> {
            if n.label().as_deref() == Some(label) {
                let parent = n.filtered_parent(&common_filter).and_then(|p| p.label());
                return Some((n.bounding_box().unwrap(), parent));
            }
            n.children().find_map(|c| go(c, label))
        }
        go(self.rt.core().semantic_view().a11y()?.shared.read().root(), label)
    }

    fn focus(&self) -> Option<String> {
        let shared = self.rt.core().semantic_view().a11y()?.shared.clone();
        let tree = shared.read();
        let id = tree.focus_id();
        (id != tree.root().id()).then(|| tree.node_by_id(id).expect("focus is on a node").label()).flatten()
    }

    /// The page's nodes in the tree, wherever they hang.
    fn held(&self) -> usize {
        self.rt.core().semantic_view().a11y().map_or(0, |t| t.shared.read().count_nodes_matching(rune_runtime::a11y::batch::is_grafted))
    }

    /// The id in the window's tree of the page's node `local`.
    fn id_of(&self, local: NodeId) -> NodeId { rune_runtime::a11y::batch::page_id(self.subtree.id(), local).unwrap() }

    fn focus_pane(&mut self, key: &'static str) {
        self.rt.update(|_, tx| tx.focus(key, true));
        self.turn();
    }
}

#[test]
fn nothing_is_asked_until_a_client_listens() {
    let mut r = Rig::new(false);
    assert_eq!(r.turn(), (false, 0));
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
    assert_eq!(r.change(|s| s.offset = 60.0), (true, 1));
    assert_eq!(r.page.0.lock().unwrap().fulls, 1);
    assert_eq!(r.find("Send").unwrap().0.y0, 70.0);
}

#[test]
fn only_news_is_sent_after_the_first_time() {
    let mut r = Rig::new(false);
    r.link.activate();
    r.turn();
    assert_eq!(r.turn(), (false, 0));
    r.say(|s| s.label = "Sent".into());
    assert_eq!(r.turn(), (false, 1));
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
    assert_eq!(r.held(), 0);
    assert!(r.find("Web page").is_some());
    assert_eq!(r.page.0.lock().unwrap().attached, [true, false]);
    // Back again: everything is said again.
    let same = r.subtree.clone();
    r.change(|s| s.pane = Some(same));
    assert!(r.find("Send").is_some());
    assert_eq!(r.page.0.lock().unwrap().fulls, 3);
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
    let ask = |target_node| ActionRequest { action: Action::Click, target_tree: TreeId::ROOT, target_node, data: None };
    r.link.queue_action(ask(r.id_of(BUTTON)));
    r.link.queue_action(ask(rune_runtime::a11y::batch::page_id(r.subtree.id() + 1, BUTTON).unwrap()));
    r.turn();
    assert_eq!(r.page.0.lock().unwrap().actions, [(BUTTON, Action::Click)]);
}

#[test]
fn starting_over_and_stopping_are_clean() {
    let mut r = Rig::new(false);
    r.link.activate();
    r.focus_pane("a");
    r.link.activate();
    r.turn();
    assert!(r.find("Send").is_some());
    assert_eq!(r.focus().as_deref(), Some("Page"));
    r.link.deactivate();
    assert_eq!(r.turn(), (false, 0));
    assert_eq!(r.page.0.lock().unwrap().attached, [true, false]);
}

#[test]
fn the_window_changes_around_a_subtree() {
    let mut r = Rig::new(false);
    r.link.activate();
    r.focus_pane("a");
    assert_eq!(r.focus().as_deref(), Some("Page"));
    // The element itself is sent again, and keeps what hangs from it.
    r.change(|s| s.note = "one");
    r.change(|s| s.note = "two");
    assert_eq!(r.focus().as_deref(), Some("Page"));
    assert_eq!(r.find("Send").unwrap().1.as_deref(), Some("Page"));
    assert_eq!(r.page.0.lock().unwrap().fulls, 1);
    // Its element goes, and what hung from it with it.
    r.change(|s| s.gone = true);
    assert_eq!(r.held(), 0);
    // Focus went on to the other pane, which shows none.
    assert_eq!(r.focus().as_deref(), Some("Web page"));
}

#[test]
fn a_node_that_left_the_page_leaves_the_tree() {
    let mut r = Rig::new(false);
    r.link.activate();
    r.turn();
    let held = r.held();
    r.say(|s| s.no_link = true);
    r.turn();
    assert_eq!(r.held(), held - 1);
    assert!(r.find("Link").is_none() && r.find("Send").is_some());
}

#[test]
fn a_point_past_the_element_finds_nothing_of_it() {
    let mut r = Rig::new(false);
    r.link.activate();
    r.say(|s| s.tall = true);
    r.turn();
    let at = |r: &Rig, y: f64| {
        let t = r.rt.core().semantic_view().a11y().unwrap().shared.clone();
        let t = t.read();
        t.root().node_at_point(rune_a11y::Point { x: 5.0, y }, &common_filter).and_then(|n| n.label())
    };
    assert_eq!(at(&r, 115.0).as_deref(), Some("Tall"));
    assert_ne!(at(&r, 300.0).as_deref(), Some("Tall"));
}

#[test]
fn a_node_lifted_out_of_one_that_goes_stays() {
    let mut r = Rig::new(false);
    r.link.activate();
    r.say(|s| s.wrapped = true);
    r.turn();
    assert_eq!(r.find("Send").unwrap().1.as_deref(), Some("Wrap"));
    r.say(|s| s.wrapped = false);
    r.turn();
    assert_eq!(r.find("Send").unwrap().1.as_deref(), Some("Page"));
    assert!(r.find("Wrap").is_none());
}
