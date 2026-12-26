//! What opens over the window ready made: the menu of a button, and dialogs.

use std::cell::RefCell;
use std::rc::Rc;

use crate::access::Role;
use crate::element::{by_keyboard, choice, column, focus_key, label, row, ChoiceKind, ChoiceNode, Element, Rect, ScrollTo, TextNode, WhiteSpace};
use crate::look::{self, Look};
use crate::popup::{Align, Placement, Side};
use crate::{key, local, win, Signal};

const EDGE: i32 = 5;

thread_local! {
    static MENU_STYLE: RefCell<Option<Rc<dyn Fn(Element) -> Element>>> = const { RefCell::new(None) };
}

/// Styles the list of every menu built after this: the function gets it and returns it styled.
pub fn set_menu_style(f: impl Fn(Element) -> Element + 'static) {
    MENU_STYLE.with(|style| *style.borrow_mut() = Some(Rc::new(f)));
}

/// An entry of a [`menu`]: `run` is called when it is chosen.
pub fn item(label: &str, run: impl Fn() + 'static) -> Element {
    choice(ChoiceKind::Item, label, || false, run)
}

/// A thin line between groups of a [`menu`], or of anything else in a column.
pub fn separator() -> Element {
    let line = row([]).height(1).margin_top(4).margin_bottom(4);
    line.with_box(|s| s.look.set(Look::Line));
    line
}

impl Element {
    /// The words at the right of an `item`: the keys that do the same, say. It only shows them.
    #[track_caller]
    pub fn hint(self, text: &str) -> Element {
        let is_item = self.with_leaf::<ChoiceNode, _>(|_, node| {
            *node.hint.borrow_mut() = text.to_string();
            node.kind == ChoiceKind::Item
        });
        assert!(is_item == Some(true), "hint() requires an item (called at {})", std::panic::Location::caller());
        self
    }
}

/// `size` of the window but for `less`; all there is where there is no window.
fn within(size: i32, less: i32) -> i32 {
    if size > 0 { size - less } else { i32::MAX }
}

fn is_entry(el: &Element) -> bool {
    !el.hidden() && !el.is_disabled() && el.with_leaf::<ChoiceNode, _>(|_, node| node.kind == ChoiceKind::Item) == Some(true)
}

/// The entry after `from`, or before it when `by` is -1, going around; from none, the first or the last.
fn next(entries: &[Element], from: Option<usize>, by: isize) -> Option<usize> {
    let count = entries.len() as isize;
    let from = from.map_or(if by > 0 { -1 } else { 0 }, |i| i as isize);
    (1..=count).map(|n| (from + by * n).rem_euclid(count) as usize).find(|i| is_entry(&entries[*i]))
}

/// Closes the menu before `el` does what it is for, and lights it while it is the marked one.
fn enter(el: &Element, i: usize, open: Signal<bool>, mark: Signal<Option<usize>>) {
    let entry = el.with_leaf::<ChoiceNode, _>(|s, node| {
        if node.kind != ChoiceKind::Item {
            return;
        }
        if s.look.get() == Look::Bare {
            s.look.set(Look::None);
        }
        node.follow(move || mark.get() == Some(i));
        node.act_with(|act| Box::new(move || {
            open.set(false);
            act();
        }));
        let cold = s.cold_mut();
        let told = cold.borrow_mut(|c| &c.on_pointer_move).take();
        *cold.borrow_mut(|c| &c.on_pointer_move) = Some(Box::new(move |x, y| {
            mark.set(Some(i));
            if let Some(f) = &told { f(x, y) }
        }));
        let told = cold.borrow_mut(|c| &c.on_hover).take();
        *cold.borrow_mut(|c| &c.on_hover) = Some(Box::new(move |inside| {
            if !inside && mark.get_untracked() == Some(i) { mark.set(None); }
            if let Some(f) = &told { f(inside) }
        }));
    });
    if entry.is_some() {
        return;
    }
    el.with_box(|s| {
        let Some(cold) = s.cold_if_owned() else { return };
        let mut click = cold.borrow_mut(|c| &c.on_click);
        if let Some(f) = click.take() {
            *click = Some(Box::new(move || {
                open.set(false);
                f();
            }));
        }
    });
}

/// A button that opens a list of `item`s. Styling it styles the button; [`set_menu_style`] is
/// for the list. The arrow keys, Enter and Esc work while it is open.
pub fn menu(name: &str, items: impl IntoIterator<Item = Element>) -> Element {
    let (open, at) = (local(false), local(Rect::default()));
    let (mark, scroll) = (local(None::<usize>), local(0));
    let entries: Rc<[Element]> = items.into_iter().collect();
    for (i, el) in entries.iter().enumerate() {
        enter(el, i, open, mark);
    }
    let first = entries.clone();
    let list = column(entries.iter().cloned()).gap(2).padding(EDGE).min_width(190).radius(14);
    list.with_box(|s| s.look.set(Look::Menu));
    let list = match MENU_STYLE.with(|style| style.borrow().clone()) {
        Some(style) => style(list),
        None => list,
    };
    let opened = list.downgrade();
    let list = list
        .max_height(|| within(win::viewport().get().1, 2 * EDGE))
        .scrollable(scroll)
        .role(Role::Menu)
        .aria_label(name.to_string())
        .modal(move || open.get())
        .on_click_outside(move || open.set(false))
        .on_window_key(move |vk| {
            let now = mark.get_untracked();
            let to = match vk {
                key::ESCAPE => {
                    open.set(false);
                    return true;
                }
                key::ENTER | key::SPACE => {
                    if let Some(el) = now.and_then(|i| entries.get(i)).filter(|_| !win::key_repeat()) { el.press(); }
                    return true;
                }
                key::DOWN => next(&entries, now, 1),
                key::UP => next(&entries, now, -1),
                key::HOME => next(&entries, None, 1),
                key::END => next(&entries, None, -1),
                _ => return false,
            };
            mark.set(to);
            if let Some(i) = to { entries[i].scroll_into_view(ScrollTo::Nearest, EDGE); }
            true
        })
        .watch(move || win::focused().get(), move |here| if !here { open.set(false) })
        .watch(move || open.get(), move |on| if on { rise(&opened) })
        .visible(move || open.get())
        .popover(move || at.get(), Placement::new(Side::Bottom, Align::Start));
    let button = choice(ChoiceKind::Opener, name, move || open.get(), || {});
    let me = button.downgrade();
    button.with_leaf::<ChoiceNode, _>(|_, node| node.act_with(|_| Box::new(move || {
        let opens = !open.get_untracked();
        if let Some(me) = me.upgrade().filter(|_| opens) {
            at.set(me.rect());
            scroll.set(0);
            mark.set(if by_keyboard() { next(&first, None, 1) } else { None });
        }
        open.set(opens);
    })));
    crate::popup::hang(&button, list);
    button
}

fn rise(opened: &crate::element::WeakElement) {
    if let Some(el) = opened.upgrade() {
        crate::popup::raise(&el);
        look::appear(&el);
    }
}

/// A dialog over the window while `open` holds true, wherever in the tree it is put. `body` goes
/// between the title and the buttons in `actions`, the last of which is the main one: it takes
/// the accent color, and Enter while no field has the focus. They close nothing by themselves;
/// Esc and the cross set `open` to false. What is chained on it styles its panel.
pub fn dialog(open: Signal<bool>, title: &str, body: Element, actions: impl IntoIterator<Item = Element>) -> Element {
    let actions: Vec<Element> = actions.into_iter().collect();
    let main = actions.last().cloned();
    if let Some(main) = &main {
        main.with_box(|s| if s.look.get() == Look::Bar { s.look.set(Look::Main) });
    }
    // A sentence alone goes on in the next line.
    body.with_leaf::<TextNode, _>(|_, node| node.white_space.set(WhiteSpace::Normal));
    let title: Rc<str> = Rc::from(title);
    let heading = label(&*title).font_size(16).font_weight(600).white_space(WhiteSpace::Normal).padding_y(3).flex(1);
    let cross = choice(ChoiceKind::Close, "Close", || false, move || open.set(false));
    let mut parts = vec![row([heading, cross]).gap(8), body];
    if !actions.is_empty() {
        parts.push(row(std::iter::once(row([]).flex(1)).chain(actions)).gap(6));
    }
    let panel = column(parts).gap(14).padding(16).radius(14).width(400).max_width(|| within(win::viewport().get().0, 32));
    panel.with_box(|s| {
        s.look.set(Look::Panel);
        *s.cold_mut().borrow_mut(|c| &c.lift) = Some(Rc::new(move |panel| over_the_window(open, &title, &main, panel)));
    });
    panel
}

fn over_the_window(open: Signal<bool>, title: &str, main: &Option<Element>, panel: Element) -> Element {
    let main = main.clone();
    let veil = row([panel])
        .items_center()
        .justify_center()
        .abs_left(0).abs_top(0).abs_right(0).abs_bottom(0)
        .background(0x000000)
        .background_alpha(0.35)
        .aria_label(title.to_string())
        .modal(move || open.get())
        .on_window_key(move |vk| match vk {
            key::ESCAPE => {
                open.set(false);
                true
            }
            key::ENTER if focus_key().is_none() => {
                // Not the Enter that opened it, still held down.
                main.as_ref().is_some_and(|main| win::key_repeat() || main.press())
            }
            _ => false,
        });
    let opened = veil.downgrade();
    veil.watch(move || open.get(), move |on| if on { rise(&opened) })
        .visible(move || open.get())
        .top_layer()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::element::{button, input, note_modality, slider};
    use crate::engine::{self, click_at};
    use crate::popup::wrap_root;
    use std::cell::Cell;

    fn in_window(run: impl FnOnce()) {
        let state = Rc::new(crate::window::State::default());
        crate::window::enter(&state, run);
    }

    fn shown(app: Element) -> Element {
        let root = wrap_root(app);
        win::set_root(root.clone());
        settle(&root);
        root
    }

    fn settle(root: &Element) {
        engine::frame_for_test(root, 600, 400);
    }

    fn popups(root: &Element) -> Vec<Element> {
        root.with_container(|c| c.children.borrow()[1..].iter().filter(|el| !el.hidden()).cloned().collect()).unwrap()
    }

    fn press(root: &Element, el: &Element) {
        let r = el.rect();
        assert!(r.w > 0, "it is not laid out");
        click_at(root, r.x + r.w / 2, r.y + r.h / 2);
        settle(root);
    }

    fn key_down(root: &Element, vk: u32) -> bool {
        let took = engine::key(vk, false, false);
        settle(root);
        took
    }

    #[test]
    fn a_menu_opens_under_its_button_and_an_entry_closes_it_first() {
        in_window(|| {
            let ran = Rc::new(Cell::new(0));
            let (told, second) = (ran.clone(), item("Second", || {}).hint("F2"));
            let first = item("First", move || told.set(told.get() + 1));
            let file = menu("File", [first.clone(), separator(), second.clone()]);
            let root = shown(row([file.clone()]).padding(20));
            assert!(popups(&root).is_empty());
            press(&root, &file);
            popups(&root)[0].with_box(|s| assert_eq!(engine::resolved_style_with_focus(&file, s, false).ring, None));
            let list = popups(&root).remove(0).rect();
            assert_eq!((list.x, list.y, list.w), (file.rect().x, file.rect().y + file.rect().h + 4, 190));
            let h = first.rect().h;
            assert_eq!((first.rect().w, second.rect().y - first.rect().y), (180, h + 2 + 4 + 1 + 4 + 2));
            press(&root, &first);
            assert_eq!((ran.get(), popups(&root).len()), (1, 0));
            press(&root, &file);
            press(&root, &file);
            assert!(popups(&root).is_empty(), "its button closes it");
            press(&root, &file);
            click_at(&root, 500, 380);
            settle(&root);
            assert!(popups(&root).is_empty(), "a press elsewhere closes it");
        });
    }

    #[test]
    fn keys_go_around_the_entries_and_past_what_is_none() {
        in_window(|| {
            let ran = Rc::new(RefCell::new(String::new()));
            let entry = |name: &'static str| {
                let ran = ran.clone();
                item(name, move || ran.borrow_mut().push_str(name))
            };
            let file = menu("File", [separator(), entry("a"), entry("b").visible(|| false), label("Recent"), entry("c")]).focusable("file");
            let root = shown(row([file.clone()]));
            crate::element::focus("file");
            settle(&root);
            assert!(key_down(&root, key::ENTER) && popups(&root).len() == 1);
            assert_eq!(focus_key(), None, "it has the keyboard to itself");
            assert!(key_down(&root, key::ENTER));
            assert_eq!((&*ran.take(), popups(&root).len(), focus_key().as_deref()), ("a", 0, Some("file")), "it opens on the first");
            for (keys, runs) in [(&[key::DOWN][..], "c"), (&[key::DOWN, key::DOWN], "a"), (&[key::UP], "c"), (&[key::END, key::HOME], "a")] {
                key_down(&root, key::SPACE);
                for vk in keys { assert!(key_down(&root, *vk)); }
                key_down(&root, key::ENTER);
                assert_eq!(ran.take(), runs);
            }
            key_down(&root, key::ENTER);
            assert!(key_down(&root, key::ESCAPE) && popups(&root).is_empty() && ran.borrow().is_empty());
            assert!(!key_down(&root, key::DOWN), "closed, it takes no key");
        });
    }

    #[test]
    fn a_menu_of_nothing_answers_the_keys_with_nothing() {
        in_window(|| {
            let root = shown(row([menu("Empty", [separator()]).focusable("empty")]));
            crate::element::focus("empty");
            for vk in [key::ENTER, key::DOWN, key::UP, key::END, key::ENTER] { assert!(key_down(&root, vk)); }
            assert_eq!(popups(&root).len(), 1);
        });
    }

    #[test]
    fn a_dialog_closes_by_its_cross_and_esc_and_enter_is_for_the_main_button() {
        in_window(|| {
            let (open, ran) = (crate::signal(false), crate::signal(0));
            let (keep, delete) = (button("Keep", move || open.set(false)), button("Delete", move || ran.set(ran.get_untracked() + 1)));
            let panel = dialog(open, "Delete?", label("It is gone for good. ".repeat(6)), [keep.clone(), delete.clone()]);
            let root = shown(column([button("Ask", move || open.set(true)), panel.clone()]));
            assert!(popups(&root).is_empty() && !key_down(&root, key::ENTER));
            open.set(true);
            settle(&root);
            let r = panel.rect();
            assert_eq!((r.x, r.w, popups(&root)[0].rect()), (100, 400, Rect { x: 0, y: 0, w: 600, h: 400 }));
            panel.with_box(|s| assert_eq!(engine::resolved_style_with_focus(&panel, s, false).ring, None));
            assert!(r.h > 16 * 2 + 28 + 14 * 2 + 36 + 30, "its sentence wraps");
            assert_eq!(delete.rect().x + delete.rect().w, r.x + r.w - 16);
            let looks = |el: &Element| el.with_box(|s| s.look.get());
            assert!(looks(&keep) == Look::Bar && looks(&delete) == Look::Main);
            assert!(key_down(&root, key::ENTER) && ran.get() == 1 && open.get());
            assert!(key_down(&root, key::ESCAPE) && !open.get() && popups(&root).is_empty());
            open.set(true);
            settle(&root);
            click_at(&root, r.x + r.w - 16 - 14, r.y + 16 + 14);
            assert!(!open.get(), "the cross");
        });
    }

    #[test]
    fn a_field_in_a_dialog_keeps_its_enter() {
        in_window(|| {
            let (open, ran) = (crate::signal(true), crate::signal(0));
            let field = input("dialog-name", "a", "");
            let root = shown(column([dialog(open, "Name", field, [button("Save", move || ran.set(1))])]));
            crate::element::focus("dialog-name");
            settle(&root);
            key_down(&root, key::ENTER);
            assert_eq!((ran.get(), focus_key().as_deref()), (0, Some("dialog-name")));
        });
    }

    #[test]
    fn what_is_chained_on_a_dialog_is_for_its_panel_wherever_it_is_put() {
        in_window(|| {
            let open = crate::signal(true);
            let make = move || dialog(open, "One", row([]), []).width(300).padding(8);
            let (plain, inside, hidden) = (make(), make(), make());
            let (a, b) = (inside.clone(), hidden.clone());
            let root = shown(column([plain.clone(), crate::reactive(move || a.clone()), b.visible(|| false), label("after")]));
            for panel in [&plain, &inside] {
                assert_eq!((panel.rect().x, panel.rect().w), (150, 300));
            }
            assert_eq!(hidden.rect().w, 0);
            let app = crate::popup::app_root(&root).unwrap();
            app.with_container(|c| assert!(c.children.borrow()[..3].iter().all(Element::hidden), "placeholders stand there"));
        });
    }

    #[test]
    fn the_last_that_opens_is_on_top() {
        in_window(|| {
            let (outer, inner) = (crate::signal(false), crate::signal(false));
            let file = menu("File", [item("a", || {})]);
            let (second, cross) = (dialog(inner, "Second", file.clone(), []), |el: &Element| el.rect());
            let first = dialog(outer, "First", column([label("text"), second.clone()]), []).on_click_outside(move || outer.set(false));
            let root = shown(column([first.clone()]));
            outer.set(true);
            settle(&root);
            inner.set(true);
            settle(&root);
            let top = popups(&root).pop().unwrap();
            assert!(top.with_container(|c| c.children.borrow()[0].same(&second)).unwrap());
            press(&root, &file);
            assert_eq!(popups(&root).len(), 3);
            assert!(popups(&root)[2].rect().y > cross(&file).y, "the menu is over the dialog it is in");
            let list = popups(&root)[2].rect();
            click_at(&root, list.x + 20, list.y + 20);
            settle(&root);
            assert!(outer.get() && inner.get() && popups(&root).len() == 2, "a press in the menu is one inside the dialogs");
        });
    }

    #[test]
    fn the_app_styles_the_list_of_its_menus() {
        in_window(|| {
            set_menu_style(|list| list.background(0x123456).min_width(300));
            let file = menu("File", [item("a", || {})]);
            MENU_STYLE.with(|style| style.borrow_mut().take());
            let root = shown(row([file.clone()]));
            press(&root, &file);
            let list = popups(&root).remove(0);
            assert_eq!((list.rect().w, list.with_box(|s| s.bg.get())), (300, Some(0x123456)));
        });
    }

    #[test]
    fn menus_of_rows_leave_nothing_behind() {
        in_window(|| {
            let many = crate::signal(vec![1, 2, 3]);
            let root = shown(column([]).each(move || many.get(), |n| *n, |n| menu(&n.to_string(), [item("a", || {})])));
            let held = || root.with_container(|c| c.children.borrow().len()).unwrap();
            assert_eq!(held(), 4);
            many.set(vec![2]);
            settle(&root);
            settle(&root);
            assert_eq!(held(), 2);
        });
    }

    #[test]
    #[should_panic(expected = "hint() requires an item")]
    fn a_hint_is_for_an_item() {
        slider(0, 1, 0, |_| {}).hint("F2");
    }

    #[test]
    fn a_menu_opened_by_the_pointer_marks_nothing() {
        in_window(|| {
            let ran = crate::signal(0);
            let file = menu("File", [item("a", move || ran.set(1))]);
            let root = shown(row([file.clone()]));
            note_modality(false);
            press(&root, &file);
            assert!(engine::key(key::ENTER, false, false));
            assert_eq!((ran.get(), popups(&root).len()), (0, 1));
        });
    }
}
