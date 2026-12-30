//! What a screen reader is told about the window: names and roles given to elements, and the
//! tree of what matters, made from the element tree only when someone asks.

use std::cell::RefCell;
use std::rc::Rc;

use crate::element::{ButtonNode, ChoiceKind, ChoiceNode, Element, InputNode, Rect, SliderNode, TextNode};
use crate::engine::id_of;
use crate::rich::RichNode;
use crate::style::Property;

/// What an element is (the ARIA role).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Nothing worth a word: it and all it holds are left out (`aria-hidden`).
    Hidden,
    Text,
    Heading,
    Image,
    Button,
    Link,
    CheckBox,
    Switch,
    Radio,
    Tab,
    TabList,
    Menu,
    MenuItem,
    List,
    ListItem,
    ComboBox,
    Edit,
    Slider,
    Progress,
    Status,
    Dialog,
    Group,
}

impl Role {
    /// Its name says it all: the text in it is not told again on its own.
    fn is_control(self) -> bool {
        use Role::*;
        matches!(self, Button | Link | CheckBox | Switch | Radio | Tab | MenuItem | ComboBox | Edit | Slider | Progress)
    }

    fn named_by_content(self) -> bool {
        self.is_control() && !matches!(self, Role::Edit | Role::Slider | Role::Progress) || matches!(self, Role::Heading | Role::ListItem | Role::Status)
    }
}

pub(crate) type Source = Rc<RefCell<Box<dyn FnMut() -> String>>>;
type Flag = Box<dyn Fn() -> bool>;

#[derive(Default)]
pub(crate) struct Access {
    role: Option<Role>,
    label: Option<Source>,
    /// The tooltip: the name of what has no other, else more about it.
    tip: Option<Source>,
    checked: Option<Flag>,
    expanded: Option<Flag>,
}

pub(crate) fn source(text: Property<String>) -> Source {
    match text {
        Property::Value(s) => Rc::new(RefCell::new(Box::new(move || s.clone()))),
        Property::Dynamic(f) => Rc::new(RefCell::new(f)),
    }
}

fn said(source: &Source) -> String {
    source.try_borrow_mut().map(|mut f| f()).unwrap_or_default()
}

impl Element {
    fn access(self, set: impl FnOnce(&mut Access)) -> Element {
        self.with_box(|s| set(s.cold_mut().borrow_mut(|c| &c.access).get_or_insert_default()));
        self
    }

    /// Says what the element is to a screen reader. Buttons, inputs, sliders, text and whatever
    /// has an `on_click` need no telling.
    pub fn role(self, role: Role) -> Element {
        self.access(|a| a.role = Some(role))
    }

    /// The name a screen reader says (`aria-label`), in place of the text inside. Without one an
    /// element that holds no text goes by its `tooltip`. A closure is read when asked for only.
    pub fn aria_label(self, text: impl Into<Property<String>>) -> Element {
        let text = source(text.into());
        self.access(|a| a.label = Some(text))
    }

    /// Whether it is on, for a checkbox or switch, or the chosen one of a list, tab or radio
    /// (`aria-checked`, `aria-selected`).
    pub fn aria_checked(self, f: impl Fn() -> bool + 'static) -> Element {
        self.access(|a| a.checked = Some(Box::new(f)))
    }

    /// Whether what it opens is open (`aria-expanded`).
    pub fn aria_expanded(self, f: impl Fn() -> bool + 'static) -> Element {
        self.access(|a| a.expanded = Some(Box::new(f)))
    }

    pub(crate) fn access_tip(&self, tip: Source) {
        self.with_box(|s| s.cold_mut().borrow_mut(|c| &c.access).get_or_insert_default().tip = Some(tip));
    }
}

#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
pub(crate) struct Node {
    pub el: Element,
    pub id: usize,
    pub role: Role,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    /// Where it shows; empty when scrolled or cut away.
    pub rect: Rect,
    tip: Option<Source>,
}

pub(crate) struct Tree {
    pub nodes: Vec<Node>,
    pub top: Vec<usize>,
}

struct Walk {
    nodes: Vec<Node>,
    /// The modal layer each node is on, and how many there are.
    layers: Vec<usize>,
    layer: usize,
}

fn with_access<R>(el: &Element, f: impl FnOnce(&Access) -> R) -> Option<R> {
    let s = el.box_style().filter(|s| s.has_cold())?;
    let access = s.access.borrow();
    access.as_ref().map(|a| f(a))
}

fn leaf<T: 'static, R>(el: &Element, f: impl FnOnce(&T) -> R) -> Option<R> {
    match el {
        Element::Leaf(leaf) => leaf.state.as_any().downcast_ref::<T>().map(f),
        _ => None,
    }
}

fn text_in(el: &Element) -> Option<String> {
    leaf(el, |n: &TextNode| n.value.borrow().clone())
        .or_else(|| leaf(el, |n: &RichNode| n.said()))
        .or_else(|| leaf(el, |n: &ButtonNode| n.label.clone()))
        .or_else(|| leaf(el, |n: &ChoiceNode| n.label.clone()))
        .filter(|text| text.chars().any(|c| !c.is_whitespace()))
}

fn role_of(el: &Element, in_control: bool) -> Option<Role> {
    let given = with_access(el, |a| (a.role, a.label.is_some()));
    if let Some((Some(role), _)) = given {
        return Some(role);
    }
    let of_leaf = leaf(el, |_: &ButtonNode| Role::Button)
        .or_else(|| leaf(el, ChoiceNode::role))
        .or_else(|| leaf(el, |_: &InputNode| Role::Edit))
        .or_else(|| leaf(el, |_: &SliderNode| Role::Slider));
    if of_leaf.is_some() {
        return of_leaf;
    }
    let s = el.box_style()?;
    if s.has_cold() && s.on_click.borrow().is_some() {
        return Some(Role::Button);
    }
    if matches!(el, Element::Container(c) if c.modal.get()) {
        return Some(Role::Dialog);
    }
    if let Element::Leaf(_) = el {
        if given.is_some_and(|(_, label)| label) {
            return Some(if text_in(el).is_some() { Role::Text } else { Role::Image });
        }
        return (!in_control && text_in(el).is_some()).then_some(Role::Text);
    }
    let named = given.is_some_and(|(_, label)| label);
    (named || (s.has_cold() && s.focusable.borrow().is_some())).then_some(Role::Group)
}

impl Walk {
    fn visit(&mut self, el: &Element, holder: Option<usize>, in_control: bool, clip: Rect, tip: Option<&Source>) {
        match el {
            Element::Show(n) => {
                if n.value.get() {
                    self.visit(&n.inner, holder, in_control, clip, tip);
                }
                return;
            }
            Element::Reactive(n) => return self.visit(&n.inner.borrow(), holder, in_control, clip, tip),
            _ => {}
        }
        let role = role_of(el, in_control);
        if el.hidden() || role == Some(Role::Hidden) {
            return;
        }
        if matches!(el, Element::Container(c) if c.modal.get()) {
            self.layer += 1;
        }
        let own_tip = with_access(el, |a| a.tip.clone()).flatten();
        let tip = own_tip.as_ref().or(tip);
        let rect = el.rect().intersect(clip);
        let rect = if rect.w > 0 && rect.h > 0 { rect } else { Rect::default() };
        let (holder, in_control, tip) = match role {
            Some(role) => {
                let at = self.nodes.len();
                self.nodes.push(Node { el: el.clone(), id: id_of(el), role, parent: holder, children: Vec::new(), rect, tip: tip.cloned() });
                self.layers.push(self.layer);
                (Some(at), in_control || role.is_control() || role.named_by_content() && role != Role::ListItem, None)
            }
            None => (holder, in_control, tip),
        };
        if let Element::Container(c) = el {
            let clip = if c.clips() { rect } else { clip };
            // In the order written, not the one painted.
            for child in c.children.borrow().iter() {
                self.visit(child, holder, in_control, clip, tip);
            }
        }
    }
}

/// Accessibility tree clipped to `(w, h)`, restricted to the topmost modal layer if any.
pub(crate) fn tree(root: &Element, (w, h): (i32, i32)) -> Tree {
    let mut walk = Walk { nodes: Vec::new(), layers: Vec::new(), layer: 0 };
    walk.visit(root, None, false, Rect { x: 0, y: 0, w, h }, None);
    let Walk { nodes: all, layers, layer } = walk;
    let mut place = vec![None; all.len()];
    let (mut nodes, mut top): (Vec<Node>, _) = (Vec::new(), Vec::new());
    for (i, mut node) in all.into_iter().enumerate().filter(|(i, _)| layers[*i] == layer) {
        let at = nodes.len();
        place[i] = Some(at);
        node.parent = node.parent.and_then(|p| place[p]);
        match node.parent {
            Some(p) => nodes[p].children.push(at),
            None => top.push(at),
        }
        nodes.push(node);
    }
    Tree { nodes, top }
}

fn content(el: &Element, out: &mut String) {
    match el {
        Element::Show(n) => {
            if n.value.get() {
                content(&n.inner, out);
            }
            return;
        }
        Element::Reactive(n) => return content(&n.inner.borrow(), out),
        _ => {}
    }
    if el.hidden() || with_access(el, |a| a.role == Some(Role::Hidden)) == Some(true) {
        return;
    }
    if let Some(text) = label_of(el).or_else(|| text_in(el)) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(text.trim());
    } else if let Element::Container(c) = el {
        c.children.borrow().iter().for_each(|child| content(child, out));
    }
}

fn label_of(el: &Element) -> Option<String> {
    let label = with_access(el, |a| a.label.clone()).flatten()?;
    Some(said(&label)).filter(|text| !text.is_empty())
}

#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
impl Node {
    fn given_name(&self) -> String {
        if let Some(label) = label_of(&self.el) {
            return label;
        }
        if let Some(text) = text_in(&self.el) {
            return text;
        }
        let mut text = String::new();
        if self.role.named_by_content() {
            content(&self.el, &mut text);
        }
        text
    }

    pub fn name(&self) -> String {
        let name = self.given_name();
        if !name.is_empty() {
            return name;
        }
        let tip = self.tip.as_ref().map(said).unwrap_or_default();
        if !tip.is_empty() {
            return tip;
        }
        leaf(&self.el, |n: &InputNode| n.placeholder.borrow().clone()).unwrap_or_default()
    }

    /// What its tooltip adds to the name.
    pub fn help(&self) -> String {
        let name = self.given_name();
        let tip = self.tip.as_ref().map(said).unwrap_or_default();
        if name.is_empty() || name == tip { String::new() } else { tip }
    }

    pub fn checked(&self) -> Option<bool> {
        with_access(&self.el, |a| a.checked.as_ref().map(|f| f())).flatten().or_else(|| {
            let holds = |kind| matches!(kind, ChoiceKind::Check | ChoiceKind::Switch | ChoiceKind::Tab);
            leaf(&self.el, |n: &ChoiceNode| holds(n.kind).then(|| n.is_on())).flatten()
        })
    }

    pub fn expanded(&self) -> Option<bool> {
        with_access(&self.el, |a| a.expanded.as_ref().map(|f| f())).flatten()
            .or_else(|| leaf(&self.el, |n: &ChoiceNode| (n.kind == ChoiceKind::Opener).then(|| n.is_on())).flatten())
    }

    /// The text of an input; None for anything else and for a masked one.
    pub fn value(&self) -> Option<String> {
        leaf(&self.el, |n: &InputNode| (!n.is_masked()).then(|| n.value.borrow().clone())).flatten()
    }

    pub fn is_masked(&self) -> bool {
        leaf(&self.el, InputNode::is_masked) == Some(true)
    }

    pub fn is_disabled(&self) -> bool {
        self.el.is_disabled()
    }

    pub fn set_value(&self, text: &str) {
        leaf(&self.el, |n: &InputNode| n.replace_all(text));
    }

    /// (value, least, most) of a slider.
    pub fn range(&self) -> Option<(i32, i32, i32)> {
        leaf(&self.el, |n: &SliderNode| (n.value.get(), n.min, n.max))
    }

    pub fn slide_to(&self, value: i32) {
        if let Element::Leaf(l) = &self.el {
            if let Some(slider) = l.state.as_any().downcast_ref::<SliderNode>() {
                slider.set_value(&l.box_, value.clamp(slider.min, slider.max));
                if let Some(f) = slider.on_release.borrow().as_ref() {
                    f(slider.value.get());
                }
            }
        }
    }

    pub fn focus_key(&self) -> Option<Rc<str>> {
        crate::engine::focus_key_of(&self.el).map(|(key, _)| key).filter(|_| !self.is_disabled())
    }

    pub fn pressable(&self) -> bool {
        leaf(&self.el, |_: &ChoiceNode| ()).is_some()
            || self.el.box_style().is_some_and(|s| s.has_cold() && s.on_click.borrow().is_some())
    }

    pub fn press(&self) {
        crate::engine::no_click();
        self.el.press();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{button, column, input, label, row};

    fn told(root: &Element) -> Vec<(Role, String, Option<usize>)> {
        crate::layout::layout_root(root, 300, 200, 0);
        tree(root, (300, 200)).nodes.iter().map(|n| (n.role, n.name(), n.parent)).collect()
    }

    #[test]
    fn controls_go_by_their_text_label_or_tooltip_and_plain_boxes_are_not_told() {
        let title = crate::signal(String::from("Old"));
        let icon = || crate::canvas(16, 16, |_| {});
        let root = column([
            row([label("Hello"), label("  ")]),
            row([icon(), label("Send")]).on_click(|| {}).tooltip("Ctrl+Enter"),
            row([icon()]).on_click(|| {}).tooltip("Close"),
            row([label("x")]).on_click(|| {}).aria_label(move || title.get()).aria_checked(|| true).role(Role::Switch),
            label("secret").role(Role::Hidden),
            label("gone").visible(|| false),
            input("k", "typed", "Search"),
            button("Go", || {}),
        ]);
        title.set("Regenerating title".into());
        assert_eq!(told(&root), [
            (Role::Text, "Hello".to_string(), None),
            (Role::Button, "Send".to_string(), None),
            (Role::Button, "Close".to_string(), None),
            (Role::Switch, "Regenerating title".to_string(), None),
            (Role::Edit, "Search".to_string(), None),
            (Role::Button, "Go".to_string(), None),
        ]);
        let tree = tree(&root, (300, 200));
        assert_eq!((tree.nodes[1].help(), tree.nodes[2].help()), ("Ctrl+Enter".to_string(), String::new()));
        assert_eq!((tree.nodes[3].checked(), tree.nodes[4].value()), (Some(true), Some("typed".to_string())));
    }

    #[test]
    fn buttons_in_a_clickable_row_stay_reachable_under_it() {
        let hits = crate::signal(0);
        let inner = row([label("Archive")]).on_click(move || hits.set(hits.get() + 1));
        let root = column([row([label("Thread"), inner]).on_click(|| {})]);
        assert_eq!(told(&root), [(Role::Button, "Thread Archive".to_string(), None), (Role::Button, "Archive".to_string(), Some(0))]);
        tree(&root, (300, 200)).nodes[1].press();
        assert_eq!(hits.get(), 1);
    }

    #[test]
    fn a_modal_is_all_there_is_and_what_is_cut_away_has_no_place() {
        let long = column([label("a").height(100), label("b").height(100), label("c").height(100)]).height(150).overflow_hidden();
        crate::layout::layout_root(&long, 300, 200, 0);
        let t = tree(&long, (300, 200));
        assert_eq!(t.nodes.iter().map(|n| n.rect.h).collect::<Vec<_>>(), [100, 50, 0]);
        let root = column([label("behind"), column([label("Sure?")]).modal(true).aria_label("Delete")]);
        assert_eq!(told(&root), [(Role::Dialog, "Delete".to_string(), None), (Role::Text, "Sure?".to_string(), Some(0))]);
    }
}
