use super::*;
use super::focus::*;
use super::layers::*;
use super::paint::*;
use super::pointer::*;
use super::scroll::*;
use super::update::*;
use crate::leaf::UpdateCtx;
use crate::{canvas, column, row, signal};

fn pass(tree: &Element, full: bool) {
    update_node(tree, &mut damage::Damage::new(), &mut false, &mut Vec::new(), &mut Vec::new(), full);
}

fn lcg(mut seed: u32) -> impl FnMut(u32) -> u32 {
    move |below| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) % below
    }
}

struct TestWindow;

impl TestWindow {
    fn new(w: i32, h: i32) -> Self {
        TEST_WINDOW.set((w, h));
        Self
    }
}

impl Drop for TestWindow {
    fn drop(&mut self) {
        TEST_WINDOW.set((1 << 20, 1 << 20));
    }
}

struct TestRecorder(TestWindow);

impl TestRecorder {
    fn new(w: i32, h: i32) -> Self {
        let win = TestWindow::new(w, h);
        crate::render::record::start_for_test([w as u32, h as u32]);
        Self(win)
    }
}

impl Drop for TestRecorder {
    fn drop(&mut self) {
        TAPES_OFF.set(false);
        TAPE_CHECK_ON.set(false);
        crate::element::ALL_LINES.set(false);
        crate::render::record::stop();
        clear_hover();
        forget_plans();
        forget_inks();
    }
}

fn shown(el: &Element) -> bool {
    let Element::Show(n) = el else { unreachable!() };
    n.value.get()
}

#[test]
fn a_shadow_follows_its_signal_and_its_reach_counts_the_spread() {
    use crate::{Shadow, Shadows};
    let dark = signal(false);
    let el = column([]).width(20).height(10).box_shadow(move || {
        if dark.get() {
            [Shadow::new(0, 0.5, 4, 0, 6).spread(-2), Shadow::new(0xFFFFFF, 0.1, 0, 0, 1).inset()].into()
        } else {
            Shadows::from(Shadow::new(0, 0.2, 0, 0, 1).spread(3))
        }
    });
    let root = column([el.clone()]).padding(40);
    layout::layout_root(&root, 200, 100, 0);
    mounted(&root);
    let r = el.rect();
    assert_eq!(union_rect(&el), Rect { x: r.x - 3, y: r.y - 2, w: r.w + 6, h: r.h + 6 });
    dark.set(true);
    pass(&root, false);
    // Six down, two in, and out as far as a blur of 4 paints; the inset layer adds nothing.
    assert_eq!(raster::blur_support(4), 6);
    assert_eq!(union_rect(&el), Rect { x: r.x - 4, y: r.y, w: r.w + 8, h: r.h + 10 });
    el.with_box(|s| assert_eq!(s.shadows.borrow().len(), 2));
}

/// A list over a card that stands in a bar of its own: the shadow of the card falls on the list.
fn list_over_a_card(shadow: impl Into<crate::Property<crate::Shadows>>) -> (Element, Element, Element, crate::Signal<i32>) {
    let at = signal(0);
    let list = column((0..60).map(|_| column([]).height(20)).collect::<Vec<_>>())
        .height(300).stretch().background(0x202020).scrollable(at);
    let bar = column([row([column([]).flex(1).height(60).background(0x303030).radius(8).box_shadow(shadow)]).stretch()]).stretch();
    let root = column([list.clone(), bar.clone()]).background(0x101010);
    HAS_FIXED_BACKGROUNDS.set(false);
    mounted(&root);
    layout::layout_root(&root, 400, 400, 0);
    (root, list, bar, at)
}

#[test]
fn a_shadow_that_falls_out_of_its_holders_counts_for_them() {
    use crate::Shadow;
    let (root, list, bar, _) = list_over_a_card(Shadow::new(0, 0.75, 32, 0, 14).spread(-18));
    // Down 14, in 18, out 54: 22 above the card.
    assert_eq!((union_rect(&bar).y, cast_rect(&bar).y), (300, 278));
    let over = Rect { x: 0, y: 280, w: 400, h: 10 };
    assert!(casts_in(&bar, over) && scroll_paints(&bar, over), "asked to draw where only the shadow is");
    for y in 200..300 {
        let line = Rect { y, h: 1, ..over };
        assert_eq!(casts_in(&bar, line), intersects(cast_rect(&bar), line), "row {y}");
    }
    let Element::Container(c) = &list else { unreachable!() };
    let r = c.rect.get();
    let plane = plane_of(&root, c, r).unwrap();
    assert_eq!(plane.fixed, vec![Rect { x: 0, y: 278, w: 400, h: 22 }], "it stays while the list moves");
    assert!(find_opaque_cover(&root, over, window_rect(), 0, 0, false, true).is_none_or(|(el, ..)| !el.same(&list)),
        "the list alone does not hide all that is under and over it there");
}

#[test]
fn what_clips_keeps_the_shadows_it_holds() {
    use crate::Shadow;
    let card = column([]).width(50).height(20).box_shadow(Shadow::new(0, 0.5, 10, 0, 0));
    let held = column([card.clone()]).overflow_hidden();
    let root = column([held.clone()]);
    mounted(&root);
    layout::layout_root(&root, 200, 100, 0);
    assert!(root.link().casts.get(), "a shadow given before the box had holders is told as they come");
    assert_eq!(cast_rect(&held), held.rect());
    assert!(cast_rect(&card).covers(card.rect().inflate(6)));
}

#[test]
fn a_shadow_given_later_reaches_the_rows_of_a_long_column() {
    use crate::{Shadow, Shadows};
    let dark = signal(false);
    let card = column([]).width(50).height(20).box_shadow(move || {
        if dark.get() { Shadow::new(0, 0.5, 10, 0, 0).into() } else { Shadows::NONE }
    });
    let mut rows: Vec<Element> = (0..INDEXED_CHILDREN as i32 + 8).map(|_| column([]).height(20)).collect();
    rows[20] = column([row([card.clone()])]);
    let root = column(rows);
    mounted(&root);
    layout::layout_root(&root, 200, 100, 0);
    let Element::Container(c) = &root else { unreachable!() };
    let above = Rect { x: 0, y: 392, w: 50, h: 4 };
    let shown = || child_range(c, &c.children.borrow(), above);
    assert_eq!(shown(), 19..20);
    assert!(!root.link().casts.get());
    dark.set(true);
    pass(&root, false);
    assert!(root.link().casts.get());
    assert_eq!(shown(), 19..21, "the row under it paints there now");
    dark.set(false);
    pass(&root, false);
    assert_eq!(shown(), 19..20);
}

#[test]
fn the_menu_key_opens_the_nearest_menu_at_its_bottom_left() {
    let at = Rc::new(Cell::new((0, 0)));
    let to = at.clone();
    let button = crate::label("Copy").focusable("copy");
    let held = crate::column([button.clone()]).on_context_menu(move |x, y| to.set((x, y))).width(80).height(20);
    let root = crate::column([crate::label("above").height(30), held]);
    layout::layout_root(&root, 200, 100, 0);
    link_children(&root);
    assert!(menu_key(0x5D, false, false) && menu_key(0x79, false, true) && !menu_key(0x79, false, false));
    assert!(menu_of(button));
    assert_eq!(at.get(), (0, 50));
    assert!(!menu_of(root));
}

#[test]
fn a_row_given_a_new_item_is_built_in_the_same_pass_and_asks_for_no_other() {
    let items = signal(vec![(1, 10), (2, 20), (3, 30)]);
    let built = Rc::new(RefCell::new(Vec::new()));
    let seen = built.clone();
    let list = column([]).each(move || items.get(), |item: &(i32, i32)| item.0, move |item: &(i32, i32)| {
        seen.borrow_mut().push(item.1);
        column([]).height(10)
    });
    let root = column([column([list])]);
    mounted(&root);
    built.borrow_mut().clear();
    DIRTY.set(false);
    items.set(vec![(1, 10), (2, 21), (3, 30)]);
    assert!(DIRTY.replace(false), "the items asked for a pass");
    pass(&root, false);
    assert_eq!(*built.borrow(), vec![21], "the row is built again with its new item, in this pass");
    assert!(!DIRTY.get(), "and the pass asks for no other one");
    assert!(!root.link().dirty.get(), "nothing on the way to the list is left marked");
}

/// Every text leaf under `el`, in tree order: what it shows and where.
fn texts(el: &Element, out: &mut Vec<(String, Rect)>) {
    match el {
        Element::Container(c) => for child in c.children.borrow().iter() { texts(child, out); },
        Element::Show(n) => texts(&n.inner, out),
        Element::Reactive(n) => texts(&n.inner.borrow(), out),
        Element::Leaf(_) => out.extend(el.with_leaf::<crate::element::TextNode, _>(|_, n| (n.value.borrow().clone(), el.rect()))),
    }
}

/// The nodes under `el`, itself first, in tree order.
fn nodes(el: &Element, out: &mut Vec<usize>) {
    out.push(id_of(el));
    match el {
        Element::Container(c) => for child in c.children.borrow().iter() { nodes(child, out); },
        Element::Show(n) => nodes(&n.inner, out),
        Element::Reactive(n) => nodes(&n.inner.borrow(), out),
        Element::Leaf(_) => {}
    }
}

fn shown_texts(el: &Element) -> Vec<String> {
    let mut out = Vec::new();
    texts(el, &mut out);
    out.into_iter().map(|(value, _)| value).collect()
}

/// `invalidate_within` as it was before `within`: the path to `upto` collected, then marked.
fn invalidate_within_walked(link: &crate::element::Link, upto: &Element) {
    let mut path = Vec::new();
    let mut parent = link.parent();
    while let Some(node) = parent {
        let found = node.same(upto);
        parent = node.link().parent();
        path.push(node);
        if found { break; }
    }
    if !path.last().is_some_and(|top| top.same(upto)) {
        invalidate_link(link);
        return;
    }
    stir_kept_link(link);
    link.dirty.set(true);
    let mut below = link;
    for node in &path {
        if let Element::Container(c) = node { c.mark_child(below); }
        node.link().dirty.set(true);
        below = node.link();
    }
}

#[test]
fn marking_up_to_a_holder_marks_what_collecting_the_path_first_marked() {
    // Columns and rows three levels deep, the same tree each time it is grown.
    fn grow(depth: u32, at: u32) -> Element {
        if depth == 3 { return canvas(10, 10, |_| {}); }
        let children: Vec<Element> = (0..1 + (at * 7 + depth) % 3).map(|i| grow(depth + 1, at * 3 + i)).collect();
        if depth % 2 == 0 { column(children) } else { row(children) }
    }
    fn all(el: &Element, out: &mut Vec<Element>) {
        out.push(el.clone());
        if let Element::Container(c) = el { for child in c.children.borrow().iter() { all(child, out); } }
    }
    let (a, b) = (grow(0, 1), grow(0, 1));
    link_children(&a);
    link_children(&b);
    let (mut walked, mut bounded) = (Vec::new(), Vec::new());
    all(&a, &mut walked);
    all(&b, &mut bounded);
    let mut random = lcg(0x6A09_E667);
    let count = walked.len() as u32;
    let mut held = 0;
    for step in 0..1000 {
        let (node, upto) = (random(count) as usize, random(count) as usize);
        // Marks a pass left behind, which the walk to the root stops at.
        let left: Vec<usize> = (0..random(3)).map(|_| random(count) as usize).collect();
        let run = |nodes: &[Element], old: bool| {
            for el in nodes {
                el.link().dirty.set(false);
                if let Element::Container(c) = el { c.marked.set((0, 0)); }
            }
            for &i in &left { nodes[i].link().dirty.set(true); }
            DIRTY.set(false);
            FULL.set(false);
            if old {
                invalidate_within_walked(nodes[node].link(), &nodes[upto]);
            } else {
                invalidate_within(nodes[node].link(), &nodes[upto]);
            }
            let marks: Vec<(bool, (u32, u32))> = nodes.iter().map(|el| {
                let marked = match el { Element::Container(c) => c.marked.get(), _ => (0, 0) };
                (el.link().dirty.get(), marked)
            }).collect();
            (marks, DIRTY.get(), FULL.get())
        };
        assert_eq!(run(&bounded[..], false), run(&walked[..], true), "step {step}: node {node} up to {upto}");
        if under(walked[node].link(), id_of(&walked[upto])) { held += 1; }
    }
    assert!(held > 50, "{held} steps marked up to a holder");
}

#[test]
fn a_row_handed_a_new_item_keeps_its_elements_and_runs_only_what_reads_it() {
    use crate::{text, Item};
    let items = signal(vec![(1u32, 10u32), (2, 20), (3, 30)]);
    let (built, runs) = (Rc::new(Cell::new(0)), Rc::new(RefCell::new(Vec::new())));
    let (count, log) = (built.clone(), runs.clone());
    let list = column([]).each_item(
        move || items.get(),
        |item: &(u32, u32)| item.0,
        move |item: Item<(u32, u32)>| {
            count.set(count.get() + 1);
            let key = item.with_untracked(|it| it.0);
            let (told, sized, wide) = (log.clone(), log.clone(), item.clone());
            row([
                text(move || {
                    told.borrow_mut().push(key);
                    item.with(|it| it.1.to_string())
                }),
                column([]).height(5).width(move || {
                    sized.borrow_mut().push(key);
                    wide.with(|it| it.1 as i32 / 10)
                }),
            ])
        },
    );
    let root = column([column([list.clone()])]);
    mounted(&root);
    layout::layout_root(&root, 200, 100, 0);
    let under = || {
        let mut out = Vec::new();
        nodes(&list, &mut out);
        out
    };
    let before = under();
    assert_eq!(shown_texts(&list), ["10", "20", "30"]);
    built.set(0);
    runs.borrow_mut().clear();
    DIRTY.set(false);
    items.set(vec![(1, 10), (2, 35), (3, 30)]);
    assert!(DIRTY.replace(false), "the items asked for a pass");
    pass(&root, false);
    assert_eq!(built.get(), 0, "no row is built again");
    assert_eq!(*runs.borrow(), [2, 2], "the text and the width of that row read the item; nothing else ran");
    assert_eq!(under(), before, "the row keeps its elements");
    assert_eq!(shown_texts(&list), ["10", "35", "30"]);
    assert!(!DIRTY.get(), "and the pass asks for no other one");
    assert!(!root.link().dirty.get(), "nothing on the way to the list is left marked");
}

#[test]
fn a_list_handing_its_rows_their_items_shows_what_one_building_them_again_shows() {
    use crate::{label, text, Item};
    let mut random = lcg(0x1B87_3593);
    let tall = |value: u32| 4 + (value % 5) as i32 * 3;
    let items = signal((0..12u32).map(|key| (key, key * 7 % 23)).collect::<Vec<_>>());
    // The same rows twice: built again with each item that changes, or handed it.
    let rebuilt = column([]).each(move || items.get(), |item: &(u32, u32)| item.0, move |item: &(u32, u32)| {
        row([label(format!("{}:{}", item.0, item.1)), column([]).width(6).height(tall(item.1))])
    });
    let built = Rc::new(RefCell::new(Vec::new()));
    let log = built.clone();
    let handed = column([]).each_item(move || items.get(), |item: &(u32, u32)| item.0, move |item: Item<(u32, u32)>| {
        log.borrow_mut().push(item.with_untracked(|it| it.0));
        let high = item.clone();
        row([
            text(move || item.with(|it| format!("{}:{}", it.0, it.1))),
            column([]).width(6).height(move || high.with(|it| tall(it.1))),
        ])
    });
    let (whole, patched) = (column([rebuilt]), column([handed]));
    mounted(&whole);
    mounted(&patched);
    let shown = |tree: &Element| {
        let (mut rects, mut values) = (Vec::new(), Vec::new());
        shown_rects(tree, &mut rects);
        texts(tree, &mut values);
        (rects, values)
    };
    let mut fresh = 12;
    for step in 0..400 {
        let before: Vec<u32> = items.with_untracked(|items| items.iter().map(|item| item.0).collect());
        let mut next = items.get_untracked();
        for _ in 0..1 + random(3) {
            let len = next.len() as u32;
            match random(6) {
                0 if len < 30 => {
                    next.insert(random(len + 1) as usize, (fresh, random(50)));
                    fresh += 1;
                }
                1 if len > 0 => {
                    next.remove(random(len) as usize);
                }
                2 if len > 1 => {
                    let (a, b) = (random(len) as usize, random(len) as usize);
                    next.swap(a, b);
                }
                3 | 4 if len > 0 => {
                    let at = random(len) as usize;
                    next[at].1 = random(50);
                }
                _ => {}
            }
        }
        // Told even when nothing changed: the lists run again over the same items.
        built.borrow_mut().clear();
        items.update(|items| *items = next);
        pass(&whole, false);
        forget_layouts(&whole);
        layout::layout_root(&whole, 200, 1000, 0);
        pass(&patched, false);
        layout::layout_root(&patched, 200, 1000, 0);
        assert_eq!(shown(&patched), shown(&whole), "step {step}");
        let after: Vec<u32> = items.with_untracked(|items| items.iter().map(|item| item.0).collect());
        for key in built.borrow().iter() {
            assert!(!before.contains(key) || !after.contains(key), "step {step}: row {key} stayed and was built again");
        }
    }
}

#[test]
fn a_row_whose_view_reads_its_item_is_built_again_when_the_item_changes() {
    use crate::{label, Item};
    let items = signal(vec![(1u32, 10u32), (2, 20), (3, 30)]);
    let built = Rc::new(RefCell::new(Vec::new()));
    let log = built.clone();
    let list = column([]).each_item(move || items.get(), |item: &(u32, u32)| item.0, move |item: Item<(u32, u32)>| {
        let (key, value) = item.with(|it| *it);
        log.borrow_mut().push(key);
        label(value.to_string())
    });
    let root = column([list.clone()]);
    mounted(&root);
    built.borrow_mut().clear();
    items.set(vec![(1, 10), (2, 21), (3, 30)]);
    DIRTY.set(false);
    pass(&root, false);
    assert_eq!(*built.borrow(), [2], "read in the view's own body, the item is the row's");
    assert_eq!(shown_texts(&list), ["10", "21", "30"]);
    assert!(!DIRTY.get(), "built in the same pass");
    // A row leaves while it still reads its item, and the item goes with it.
    items.set(vec![(1, 10), (3, 31)]);
    pass(&root, false);
    assert_eq!(*built.borrow(), [2, 3]);
    assert_eq!(shown_texts(&list), ["10", "31"]);
}

#[test]
fn a_row_dropped_while_what_read_its_item_lives_on_tells_it_nothing_more() {
    use crate::{text, Item};
    let items = signal(vec![(1u32, 10u32), (2, 20)]);
    let made: Rc<RefCell<Vec<(Element, Item<(u32, u32)>)>>> = Rc::new(RefCell::new(Vec::new()));
    let keep = made.clone();
    let list = column([]).each_item(move || items.get(), |item: &(u32, u32)| item.0, move |item: Item<(u32, u32)>| {
        let read = item.clone();
        let shown = text(move || read.with(|it| it.1.to_string()));
        keep.borrow_mut().push((shown.clone(), item));
        row([shown])
    });
    let root = column([list]);
    mounted(&root);
    let value = |el: &Element| el.with_leaf::<crate::element::TextNode, _>(|_, n| n.value.borrow().clone()).unwrap();
    let told = |el: &Element| el.with_leaf::<crate::element::TextNode, _>(|_, n| n.version.get() != n.rendered.get()).unwrap();
    let (old_text, old_item) = made.borrow()[1].clone();

    // Row 2 leaves while its text and its item are held here, and comes back with another
    // item: a row built anew, and the old text is told nothing.
    items.set(vec![(1, 10)]);
    pass(&root, false);
    items.set(vec![(1, 10), (2, 99)]);
    pass(&root, false);
    assert_eq!(made.borrow().len(), 3);
    assert_eq!(value(&made.borrow()[2].0), "99");
    assert_eq!((value(&old_text), told(&old_text)), ("20".to_string(), false));

    // The item taken out of its row still reads, in a closure made after the row left.
    assert_eq!(old_item.get_untracked(), (2, 20));
    let late = text(move || old_item.with(|it| it.1.to_string()));
    assert_eq!(value(&late), "20");

    // A reader of row 1's item that does not hold it outlives the item: the item lets go of
    // it as it goes, and dropping the reader afterwards touches nothing of the item.
    let slot = Rc::new(RefCell::new(Some(made.borrow()[0].1.clone())));
    let through = slot.clone();
    let outliving = text(move || through.borrow().as_ref().map_or(String::new(), |item| item.with(|it| it.1.to_string())));
    assert_eq!(value(&outliving), "10");
    slot.borrow_mut().take();
    made.borrow_mut().clear();
    items.set(vec![(2, 98)]);
    pass(&root, false);
    drop((old_text, late, outliving));
    items.set(vec![(1, 11), (2, 97)]);
    pass(&root, false);
    assert_eq!(value(&made.borrow()[0].0), "11");
}

#[test]
fn an_item_that_changes_repaints_what_reads_it_and_nothing_else() {
    use crate::{label, text, Item};
    let items = signal((0..8u32).map(|key| (key, 10 + key)).collect::<Vec<_>>());
    let list = column([]).each_item(move || items.get(), |item: &(u32, u32)| item.0, |item: Item<(u32, u32)>| {
        row([label("-"), text(move || item.with(|it| it.1.to_string()))]).height(20)
    });
    let tree = column([list.clone()]);
    mounted(&tree);
    let _win = TestWindow::new(200, 200);
    layout::layout_root(&tree, 200, 200, 0);
    WIDGET_DAMAGE.with(|damage| damage.borrow_mut().rects.clear());
    let Some(c) = flow_column(&list) else { unreachable!() };
    let inside = |r: &Rect, of: Rect| r.x >= of.x && r.y >= of.y && r.x + r.w <= of.x + of.w && r.y + r.h <= of.y + of.h;
    // As wide as before, the text is painted again; wider, it is laid out again in its row.
    for (at, value) in [(3, 19), (5, 1500)] {
        items.update(|items| items[at].1 = value);
        let place = c.children.borrow()[at].rect().inflate(1);
        let (dmg, expected) = damaged_frame(&tree, 200, 200);
        assert!(unrepainted(&expected, &dmg.rects).is_empty());
        let rects = dmg.rects.iter().map(|r| (r.x, r.y, r.w, r.h)).collect::<Vec<_>>();
        assert!(!rects.is_empty() && dmg.rects.iter().all(|r| inside(r, place)), "{rects:?} outside row {at} at {place:?}");
    }
    let values: Vec<String> = shown_texts(&list).into_iter().filter(|value| value != "-").collect();
    assert_eq!(values[3..6], ["19", "14", "1500"]);
}

#[test]
fn a_marked_path_is_updated_without_a_full_pass() {
    let (a, b) = (signal(false), signal(false));
    let runs_b = Rc::new(Cell::new(0));
    let counted = runs_b.clone();
    let first = column([]).visible(move || a.get());
    let second = column([]).visible(move || { counted.set(counted.get() + 1); b.get() });
    let tree = column([column([row([first.clone()])]), column([second.clone()])]);
    pass(&tree, true);
    let before = runs_b.get();
    a.set(true);
    pass(&tree, false);
    assert!(shown(&first));
    assert_eq!(runs_b.get(), before);
    b.set(true);
    pass(&tree, false);
    assert!(shown(&second));
}

#[test]
fn changes_made_while_hidden_arrive_when_shown() {
    let (open, value) = (signal(false), signal(false));
    let inner = column([]).visible(move || value.get());
    let tree = column([column([inner.clone()]).visible(move || open.get())]);
    pass(&tree, true);
    value.set(true);
    pass(&tree, false);
    assert!(!shown(&inner));
    open.set(true);
    pass(&tree, false);
    assert!(shown(&inner));
    value.set(false);
    pass(&tree, false);
    assert!(!shown(&inner));
}

#[test]
fn rebuilt_and_added_subtrees_join_the_marked_paths() {
    let (kind, value, items) = (signal(0), signal(false), signal(vec![1u32]));
    let latest: Rc<RefCell<Option<Element>>> = Rc::new(RefCell::new(None));
    let slot = latest.clone();
    let rebuilt = crate::reactive(move || {
        let _ = kind.get();
        let leaf = column([]).visible(move || value.get());
        *slot.borrow_mut() = Some(leaf.clone());
        column([leaf])
    });
    let rows: Rc<RefCell<Vec<Element>>> = Rc::new(RefCell::new(Vec::new()));
    let made = rows.clone();
    let list = column([]).each(move || items.get(), |item| *item, move |_| {
        let leaf = column([]).visible(move || value.get());
        made.borrow_mut().push(leaf.clone());
        leaf
    });
    let tree = column([rebuilt, list]);
    pass(&tree, true);
    kind.set(1);
    items.set(vec![1, 10]);
    pass(&tree, false);
    value.set(true);
    pass(&tree, false);
    assert!(shown(latest.borrow().as_ref().unwrap()));
    assert!(shown(rows.borrow().last().unwrap()));
}

#[test]
fn a_list_rerun_leaves_the_rows_it_kept_alone() {
    let (items, tint) = (signal(vec![1u32, 2, 3]), signal(0u32));
    let runs = Rc::new(Cell::new(0));
    let counted = runs.clone();
    let list = column([]).each(move || items.get(), |item| *item, move |_| {
        let counted = counted.clone();
        column([]).background(move || { counted.set(counted.get() + 1); tint.get() })
    });
    let tree = column([list]);
    pass(&tree, true);
    let built = runs.get();
    items.set(vec![1, 2, 3, 4]);
    pass(&tree, false);
    assert_eq!(runs.get(), built + 1, "only the new row's property ran");
    tint.set(7);
    pass(&tree, false);
    assert_eq!(runs.get(), built + 5, "every row, old and new, still hears its signal");
}

#[test]
fn modal_focus_from_the_registries_matches_the_tree_walk() {
    let field = || crate::input("field", String::new(), "");
    let modal = |children: Vec<Element>| column(children).modal(true);
    let open = signal(false);
    let cases: Vec<(&str, Element, bool)> = vec![
        ("no modal", column([row([field()])]), true),
        ("a modal painted after the field", column([row([field()]), modal(vec![])]), false),
        ("the field inside the modal", column([row([]), modal(vec![row([field()])])]), true),
        ("a modal painted before the field", column([modal(vec![]), row([field()])]), true),
        ("a second modal over the field's own", column([modal(vec![field()]), column([modal(vec![])])]), false),
        ("a later modal that is not shown", column([field(), modal(vec![]).shown(false)]), true),
        ("a later modal inside a closed wrapper", column([field(), modal(vec![]).visible(move || open.get())]), true),
        ("an earlier modal raised over the field", column([modal(vec![]).z_index(5), field()]), false),
        ("a later modal lowered under the field", column([field().z_index(5), modal(vec![])]), true),
        ("the field inside a closed wrapper", column([row([field()]).visible(move || open.get())]), false),
        ("no such field", column([modal(vec![])]), false),
    ];
    for (name, tree, expected) in cases {
        pass(&tree, true);
        FULL.set(false);
        FOCUSED.with(|f| *f.borrow_mut() = None);
        assert_eq!(focus_in_modal_walk(&tree, "field"), expected, "walk: {name}");
        assert_eq!(focus_over_modals(&tree, "field"), expected, "registries: {name}");
    }
}

#[test]
fn a_node_that_left_the_tree_is_not_taken_for_one_in_it() {
    let (items, kind) = (signal(vec![1u32, 2]), signal(0));
    let rows: Rc<RefCell<Vec<Element>>> = Rc::new(RefCell::new(Vec::new()));
    let made = rows.clone();
    let list = column([]).each(move || items.get(), |item| *item, move |_| {
        let row = column([]);
        made.borrow_mut().push(row.clone());
        row
    });
    let swapped: Rc<RefCell<Vec<Element>>> = Rc::new(RefCell::new(Vec::new()));
    let made = swapped.clone();
    let rebuilt = crate::reactive(move || {
        let _ = kind.get();
        let inner = column([]);
        made.borrow_mut().push(inner.clone());
        inner
    });
    let tree = column([list, rebuilt]);
    pass(&tree, true);
    let (second, first_inner) = (rows.borrow()[1].clone(), swapped.borrow()[0].clone());
    assert!(shown_under(second.link(), &tree) && shown_under(first_inner.link(), &tree));
    items.set(vec![1]);
    kind.set(1);
    pass(&tree, false);
    // Both are still alive here, held by the test the way a hover entry would hold them.
    assert!(!shown_under(second.link(), &tree), "a row dropped from the list");
    assert!(!shown_under(first_inner.link(), &tree), "a subtree a rebuild replaced");
    assert!(shown_under(rows.borrow()[0].link(), &tree) && shown_under(swapped.borrow()[1].link(), &tree));
}

/// A list of `count` lazy rows, each 30px tall but estimated at 20px, in a 100px scroller.
fn lazy_list(count: u32, scroll: crate::Signal<i32>) -> (Element, crate::Signal<Vec<u32>>, Rc<RefCell<Vec<u32>>>) {
    let items = signal((0..count).collect::<Vec<_>>());
    let built = Rc::new(RefCell::new(Vec::new()));
    let log = built.clone();
    let list = column([]).each_lazy(move || items.get(), |item| *item, |_| 20, move |item| {
        log.borrow_mut().push(*item);
        canvas(40, 30, |_| {})
    });
    let tree = column([list]).height(100).scrollable(scroll);
    mounted(&tree);
    (tree, items, built)
}

/// What `mount` and the first pass do to a root: record every holder, visit every node.
fn mounted(tree: &Element) {
    link_children(tree);
    pass(tree, true);
    FULL.set(false);
}

/// Frames without a window, until the lazy rows settle: a pass, a layout, a round of rows.
fn frame(tree: &Element) {
    for round in 0..40 {
        if round > 0 && !settle_lazy_rows(tree, true).changed { return; }
        let anchors = capture_known_scrolls(tree);
        pass(tree, false);
        layout::layout_root(tree, 100, 100, 0);
        restore_scroll(tree, anchors, &mut damage::Damage::new());
    }
    panic!("lazy rows did not settle");
}

fn rows(tree: &Element) -> Vec<Element> {
    let Element::Container(scroller) = tree else { unreachable!() };
    let Some(list) = flow_column(&scroller.children.borrow()[0]) else { unreachable!() };
    let rows = list.children.borrow().clone();
    rows
}

#[test]
fn lazy_rows_are_built_near_the_view_and_put_away_far_from_it() {
    let scroll = signal(0);
    let (tree, _, built) = lazy_list(400, scroll);
    frame(&tree);
    let first = built.borrow().clone();
    assert!(first.contains(&0) && first.len() < 40, "one view ahead of 100px, not 400 rows: {}", first.len());
    assert_eq!((rows(&tree)[0].rect().h, rows(&tree)[399].rect().h), (30, 20), "built rows measure, the rest keep the estimate");

    scroll.set(6000);
    frame(&tree);
    let top = rows(&tree).iter().position(|row| row.rect().y + row.rect().h > 0).unwrap();
    assert!(built.borrow().contains(&(top as u32)), "the rows now in view are built");
    assert!(!built.borrow()[first.len()..].contains(&0));
    assert_eq!(rows(&tree)[0].rect().h, 30, "a row put away keeps the height it measured");
    let list = LAZY.with(Registry::live).remove(0);
    assert!(!list.rows.borrow()[0].awake.get(), "rows far from the view were put away");
    assert!(list.awake.get() < 130, "{} rows awake", list.awake.get());

    scroll.set(0);
    frame(&tree);
    assert_eq!(built.borrow().iter().filter(|item| **item == 0).count(), 2, "back in reach, built again");
}

/// `lazy_list` with rows `height` px tall, still estimated at 20px; `follow` keeps the
/// scroller at its end.
fn tall_lazy_list(height: i32, scroll: crate::Signal<i32>, follow: bool) -> (Element, Rc<RefCell<Vec<u32>>>) {
    let items = signal((0..400u32).collect::<Vec<_>>());
    let built = Rc::new(RefCell::new(Vec::new()));
    let log = built.clone();
    let list = column([]).each_lazy(move || items.get(), |item| *item, |_| 20, move |item| {
        log.borrow_mut().push(*item);
        canvas(40, height, |_| {})
    });
    let tree = column([list]).height(100).scrollable(scroll);
    let tree = if follow { tree.stick_to_bottom(60) } else { tree };
    mounted(&tree);
    (tree, built)
}

/// A pass and a layout that keeps the view where it was.
fn step(tree: &Element) {
    let anchors = capture_known_scrolls(tree);
    pass(tree, false);
    layout::layout_root(tree, 100, 100, 0);
    restore_scroll(tree, anchors, &mut damage::Damage::new());
}

/// The rounds of one frame: only what the view shows is built. Says whether rows around
/// the view are left for a later frame.
fn rounds_of_a_frame(tree: &Element) -> bool {
    step(tree);
    for _ in 0..40 {
        let settled = settle_lazy_rows(tree, false);
        if !settled.changed { return settled.ahead; }
        step(tree);
    }
    panic!("the rows in view did not settle");
}

#[test]
fn a_frame_builds_no_more_rows_than_the_view_turns_out_to_show() {
    // The estimates put five rows in the 100px view; built, the first fills it three times.
    let (tree, built) = tall_lazy_list(300, signal(0), false);
    let ahead = rounds_of_a_frame(&tree);
    assert!(built.borrow().contains(&0) && built.borrow().len() <= 4, "built {:?}", built.borrow());
    assert!(!ahead, "the rows built already reach a view past the view");
    frame(&tree);
    assert!(built.borrow().len() <= 4, "nothing more within reach: {:?}", built.borrow());
}

#[test]
fn rows_around_the_view_are_built_a_batch_a_frame() {
    let (tree, built) = tall_lazy_list(30, signal(0), false);
    assert!(rounds_of_a_frame(&tree), "rows within reach of the view wait for the next frame");
    let shown = built.borrow().len();
    assert!((4..=6).contains(&shown), "the 100px view shows four rows of 30px: built {shown}");
    // One batch: the rows nearest to the view, not all the reach at once.
    assert!(settle_lazy_rows(&tree, true).changed);
    step(&tree);
    let after = built.borrow().len();
    assert!(after > shown && after < shown + 10, "a batch of {} rows", after - shown);
    assert!(built.borrow()[shown..].contains(&(shown as u32)), "nearest first");
    frame(&tree);
    assert!(built.borrow().contains(&15), "400px below the view is all built in the end");
    assert!(!settle_lazy_rows(&tree, true).ahead);
}

#[test]
fn a_list_that_follows_its_end_is_built_from_the_end() {
    let scroll = signal(i32::MAX);
    let (tree, built) = tall_lazy_list(300, scroll, true);
    rounds_of_a_frame(&tree);
    let last = rows(&tree)[399].rect();
    assert_eq!(last.y + last.h, 100, "the last row ends where the view does");
    assert!(built.borrow().contains(&399), "built {:?}", built.borrow());
    assert!(built.borrow().len() <= 4 && !built.borrow().contains(&394), "built {:?}", built.borrow());
}

#[test]
fn a_jump_to_a_row_that_was_never_built_lands_on_it() {
    let scroll = signal(0);
    let (tree, _, built) = lazy_list(400, scroll);
    frame(&tree);
    assert!(!built.borrow().contains(&250));
    // What `scroll_child_into_view` does with the list's 250th child, without a window.
    assert!(rows(&tree)[250].scroll_into_view_within(&tree, element::ScrollTo::Start, 0));
    frame(&tree);
    assert!(built.borrow().contains(&250), "the row jumped to is built");
    assert_eq!(rows(&tree)[250].rect().y, 0, "and sits at the top, whatever woke above it");
    let Element::Container(scroller) = &tree else { unreachable!() };
    let list = scroller.children.borrow()[0].clone();
    assert!(!list.scroll_child_into_view(400, element::ScrollTo::Start, 0), "there is no such row");
}

/// `lazy_list` whose rows leave 10px under themselves and may be hidden.
fn spaced_lazy_list(count: u32, scroll: crate::Signal<i32>, hidden: fn(u32) -> bool) -> Element {
    let items = signal((0..count).collect::<Vec<_>>());
    let list = column([]).each_lazy(move || items.get(), |item| *item, |_| 20, move |item| {
        let item = *item;
        canvas(40, 30, |_| {}).margin_bottom(10).visible(move || !hidden(item))
    });
    let tree = column([list]).height(100).scrollable(scroll);
    mounted(&tree);
    tree
}

#[test]
fn a_jump_lands_on_the_row_it_asked_for_though_the_row_above_it_grows() {
    let scroll = signal(0);
    let tree = spaced_lazy_list(400, scroll, |_| false);
    frame(&tree);
    // 12px above the target the view shows the row before it, which is still an estimate.
    assert!(rows(&tree)[250].scroll_into_view_within(&tree, element::ScrollTo::Start, 12));
    frame(&tree);
    assert_eq!(rows(&tree)[250].rect().y, 12, "the target is held, not the row above it");
    assert!(LANDING.with(|slot| slot.borrow().is_none()), "and let go once the rows settled");
    // A second jump, upwards this time, over rows that were never built.
    assert!(rows(&tree)[120].scroll_into_view_within(&tree, element::ScrollTo::Start, 12));
    frame(&tree);
    assert_eq!(rows(&tree)[120].rect().y, 12);
}

#[test]
fn a_scroll_set_after_a_jump_is_where_the_view_goes() {
    let scroll = signal(0);
    let tree = spaced_lazy_list(400, scroll, |_| false);
    frame(&tree);
    assert!(rows(&tree)[250].scroll_into_view_within(&tree, element::ScrollTo::Start, 12));
    scroll.set(700);
    frame(&tree);
    assert_ne!(rows(&tree)[250].rect().y, 12, "the jump was overruled");
    assert!(LANDING.with(|slot| slot.borrow().is_none()));
    let read = rows(&tree).into_iter().position(|row| row.rect().y + row.rect().h > 0).unwrap();
    assert!(read < 60, "the view stayed near the scroll the app set: row {read}");
}

#[test]
fn a_row_put_away_keeps_the_room_it_took_and_a_hidden_one_takes_none() {
    let scroll = signal(0);
    let tree = spaced_lazy_list(400, scroll, |item| item == 1);
    frame(&tree);
    assert_eq!(rows(&tree)[2].rect().y, 40, "row 0 and its margin, nothing for the hidden row 1");
    scroll.set(6000);
    frame(&tree);
    let list = LAZY.with(Registry::live).remove(0);
    assert!(!list.rows.borrow()[0].awake.get() && !list.rows.borrow()[1].awake.get());
    assert_eq!((rows(&tree)[0].rect().h, rows(&tree)[1].rect().h), (40, 0));
    assert_eq!(rows(&tree)[2].rect().y - rows(&tree)[0].rect().y, 40, "asleep, they take the same room");
}

#[test]
fn a_scroll_the_app_asked_for_is_not_taken_back_by_the_anchor() {
    let scroll = signal(0);
    let children: Vec<_> = (0..40).map(|_| canvas(40, 20, |_| {})).collect();
    let tree = column(children).height(100).scrollable(scroll);
    mounted(&tree);
    frame(&tree);
    scroll.set(300);
    frame(&tree);
    assert_eq!(scroll.get(), 300);
    let Element::Container(c) = &tree else { unreachable!() };
    assert_eq!(c.children.borrow()[15].rect().y, 0);
}

#[test]
fn rows_waking_above_the_view_do_not_move_what_is_read() {
    let scroll = signal(0);
    let (tree, _, _) = lazy_list(400, scroll);
    frame(&tree);
    // A jump (a scrollbar drag) lands among rows that are still estimates.
    scroll.set(5000);
    pass(&tree, false);
    layout::layout_root(&tree, 100, 100, 0);
    let read = rows(&tree).into_iter().find(|row| row.rect().y + row.rect().h > 0).unwrap();
    let y = read.rect().y;
    frame(&tree);
    assert_eq!(read.rect().h, 30, "the row was built");
    assert_eq!(read.rect().y, y, "rows built above it grew by 10px each; the view followed");
    assert!(scroll.get() > 5000);
}

#[test]
fn a_lazy_list_keeps_the_focused_row_and_builds_short_lists_whole() {
    let scroll = signal(0);
    let items = signal((0..400u32).collect::<Vec<_>>());
    let list = column([]).each_lazy(move || items.get(), |item| *item, |_| 20, |item| {
        if *item == 0 { crate::input("lazy-field", String::new(), "") } else { canvas(40, 30, |_| {}) }
    });
    let tree = column([list]).height(100).scrollable(scroll);
    mounted(&tree);
    frame(&tree);
    element::focus("lazy-field");
    scroll.set(6000);
    frame(&tree);
    assert!(focused_leaf(&tree, "lazy-field").is_some(), "the row with the focus stays built");
    element::blur();
    scroll.set(6030);
    frame(&tree);
    assert!(focused_leaf(&tree, "lazy-field").is_none(), "without the focus it is put away");

    let (short, _, built) = lazy_list(20, signal(0));
    frame(&short);
    assert_eq!(built.borrow().len(), 20);
}

#[test]
fn a_lazy_list_follows_its_items() {
    let scroll = signal(0);
    let (tree, items, built) = lazy_list(400, scroll);
    frame(&tree);
    let before = built.borrow().len();
    items.set((0..400u32).filter(|item| *item != 1).chain([900]).collect());
    frame(&tree);
    assert_eq!(rows(&tree).len(), 400);
    assert_eq!(built.borrow().len(), before, "kept rows are not rebuilt, and the new row is far from the view");
    assert!(!built.borrow().contains(&900));
    let list = &LAZY.with(Registry::live)[0];
    assert_eq!(list.awake.get(), list.rows.borrow().iter().filter(|row| row.awake.get()).count());
}

#[test]
fn a_registry_forgets_the_dead_and_lists_each_node_once() {
    let registry: Registry<Cell<u32>> = Registry::default();
    let kept = Rc::new(Cell::new(1));
    registry.add(&kept);
    registry.add(&kept);
    for n in 0..100 {
        registry.add(&Rc::new(Cell::new(n)));
    }
    assert!(registry.nodes.borrow().len() <= 32, "the dead are swept as the list grows");
    let live = registry.live();
    assert_eq!(live.len(), 1);
    assert!(Rc::ptr_eq(&live[0], &kept));
}

#[test]
fn a_node_nobody_walked_yet_asks_for_a_full_pass() {
    let value = signal(false);
    let tree = column([column([]).visible(move || value.get())]);
    FULL.set(false);
    value.set(true);
    assert!(FULL.get());
    let _ = tree;
}

#[test]
fn gradient_scroll_proof_rejects_custom_canvas_content() {
    let list = column([canvas(100, 400, |_| {})]).width(100).height(80).scrollable(signal(0));
    let root = column([list.clone()]).width(120).height(100).padding(10)
        .background_image(crate::RadialGradient { inner: 0xf0f0f0, outer: 0xf0f0f0, start: 0.0, end: 1.0 });
    // The window learns of the canvas as it joins the tree.
    link_children(&root);
    layout::layout_root(&root, 120, 100, 0);
    let Element::Container(c) = &list else { unreachable!() };
    assert!(scroll_region(&root, c, list.rect(), -3).is_none());
}

#[test]
fn a_leaf_that_polls_is_visited_only_when_it_has_something_to_do() {
    use crate::style::BoxStyle;
    struct Polls { due: Cell<bool>, visits: Cell<u32> }
    impl Leaf for Polls {
        fn as_any(&self) -> &dyn std::any::Any { self }
        fn natural_width(&self, _: &BoxStyle) -> i32 { 10 }
        fn layout_height(&self, _: &BoxStyle, _: i32, _: Option<i32>) -> i32 { 10 }
        fn paint(&self, _: &BoxStyle, _: u32) {}
        fn polls(&self) -> bool { true }
        fn poll_due(&self, _: &BoxStyle) -> bool { self.due.get() }
        fn update(&self, _: &BoxStyle, _: &Element, _: &mut UpdateCtx<'_>) -> bool {
            self.visits.set(self.visits.get() + 1);
            false
        }
    }
    let leaf = crate::leaf::leaf(Polls { due: Cell::new(false), visits: Cell::new(0) });
    let root = column([leaf.clone()]);
    mounted(&root);
    let Element::Leaf(node) = &leaf else { unreachable!() };
    let polls = node.state.as_any().downcast_ref::<Polls>().unwrap();
    let polled = |due| {
        polls.due.set(due);
        let before = polls.visits.get();
        mark_polled();
        pass(&root, false);
        polls.visits.get() - before
    };
    assert_eq!((polled(false), polled(true), polled(false)), (0, 1, 0));
}

#[test]
fn a_widget_whose_picture_moves_with_it_lets_a_scroll_move_the_picture() {
    struct Moves;
    impl crate::widget::Widget for Moves {
        fn scroll_copy_safe(&self) -> bool { true }
    }
    let plan = |content: Element| {
        // Another canvas in the list, though hidden, makes every step look at what it shows.
        let hidden = canvas(100, 10, |_| {}).visible(|| false);
        let list = column([content, hidden]).width(100).height(80).background(0xffffff).scrollable(signal(0));
        let root = column([list.clone()]).width(120).height(100).padding(10).background(0xf0f0f0);
        link_children(&root);
        layout::layout_root(&root, 120, 100, 0);
        let Element::Container(c) = &list else { unreachable!() };
        scroll_plan(&root, c, list.rect(), -3).is_some()
    };
    assert!(plan(crate::widget::widget(100, 400, Moves)));
    assert!(!plan(canvas(100, 400, |_| {})), "a canvas may draw what does not move with it");
}

#[test]
fn scroll_copy_rejects_nonuniform_stationary_backgrounds() {
    let list = column([canvas(30, 300, |_| {})]).width(120).height(80).scrollable(signal(0));
    let root = column([list.clone()]).width(120).height(80)
        .background_image(crate::RadialGradient { inner: 0, outer: 0xffffff, start: 0.0, end: 1.0 });
    layout::layout_root(&root, 120, 80, 0);
    let Element::Container(c) = &list else { unreachable!() };
    let c = c.clone();
    assert_eq!(scroll_layer(&root, &c, list.rect()), Some(false));
    let list = list.background(0xffffff);
    assert_eq!(scroll_layer(&root, &c, list.rect()), Some(true));
    let list = list.background_image(crate::RadialGradient { inner: 0, outer: 0xffffff, start: 0.0, end: 1.0 });
    assert_eq!(scroll_layer(&root, &c, list.rect()), Some(false));
}

#[test]
fn transform_moves_painted_bounds_but_not_layout() {
    let lift = signal(8.0f32);
    let child = column([]).width(40).height(20).abs_left(10).abs_top(10)
        .transform(move || crate::Transform { y: lift.get(), scale: 0.5, ..crate::Transform::IDENTITY });
    let tree = column([child.clone()]).width(100).height(100);
    layout::layout_root(&tree, 100, 100, 0);
    let r = child.rect();
    assert_eq!((r.x, r.y, r.w, r.h), (10, 10, 40, 20));
    // Half size about the center (30, 20), then 8px down.
    let painted = union_rect(&child);
    assert_eq!((painted.x, painted.y, painted.w, painted.h), (20, 23, 20, 10));
    let parent = union_rect(&tree);
    assert_eq!((parent.x, parent.y, parent.w, parent.h), (0, 0, 100, 100));
    let style = child.box_style().unwrap();
    assert!(!style.transform_pending());
    lift.set(0.0);
    assert!(style.transform_pending());
    child.update_properties();
    let painted = union_rect(&child);
    assert_eq!((painted.x, painted.y), (20, 15));
}

#[test]
fn layer_key_tracks_transformed_children() {
    let scale = signal(1.0f32);
    let child = column([]).width(20).height(20).background(0xff0000)
        .transform(move || crate::Transform::scale(scale.get()));
    let tree = column([child.clone()]).width(400).height(300).background(0xffffff).paint_layer();
    layout::layout_root(&tree, 400, 300, 0);
    let before = layer_key(&tree, DEFAULT_FG);
    scale.set(0.5);
    child.update_properties();
    assert_ne!(layer_key(&tree, DEFAULT_FG), before);
}

#[test]
fn hidden_overflow_bounds_damage_hover_and_hit() {
    let clicked = signal(false);
    let child = column([]).width(100).height(80).abs_left(40).abs_top(0)
        .on_click(move || clicked.set(true));
    let clipped = column([child]).width(60).height(60).overflow_hidden();
    layout::layout_root(&clipped, 60, 60, 0);
    assert_eq!(union_rect(&clipped).w, 60);
    assert!(!hit(&clipped, 80, 20, false));
    assert!(!clicked.get());
    let mut chain = Vec::new();
    hover_walk(&clipped, 80, 20, 0, false, &mut chain, &mut false, &mut false);
    assert!(chain.is_empty());
    assert!(hit(&clipped, 50, 20, false));
    assert!(clicked.get());
}

#[test]
fn outside_clicks_run_after_target_and_ignore_newly_opened_popups() {
    let shown = signal(false);
    let target = column([]).width(30).height(30).on_click(move || shown.set(!shown.get()));
    let popup = column([]).width(40).height(40).abs_left(50).abs_top(40)
        .on_click_outside(move || shown.set(false)).visible(move || shown.get());
    let tree = column([target, popup]);
    layout::layout_root(&tree, 100, 100, 0);
    let mut outside = Vec::new();
    outside_clicks(&tree, 10, 10, false, &Default::default(), &mut outside);
    hit(&tree, 10, 10, false);
    for callback in outside { callback(); }
    assert!(shown.get());
    update_node(&tree, &mut damage::Damage::new(), &mut false, &mut Vec::new(), &mut Vec::new(), true);
    layout::layout_root(&tree, 100, 100, 0);
    let mut outside = Vec::new();
    outside_clicks(&tree, 60, 50, false, &Default::default(), &mut outside);
    assert!(outside.is_empty());
    outside_clicks(&tree, 10, 10, false, &Default::default(), &mut outside);
    hit(&tree, 10, 10, false);
    for callback in outside { callback(); }
    assert!(!shown.get());
}

#[test]
fn hovering_a_plain_parent_repaints_what_only_shows_while_it_is_hovered() {
    let tree = column([
        column([]).width(80).height(20),
        column([]).width(60).height(20).hover_only(),
    ])
    .width(100)
    .height(100);
    layout::layout_root(&tree, 100, 100, 0);
    let mut chain = Vec::new();
    hover_walk(&tree, 90, 90, 0, false, &mut chain, &mut false, &mut false);
    assert_eq!(hover_damage(&chain), vec![Rect { x: 0, y: 20, w: 60, h: 20 }]);
}

#[test]
fn opaque_layer_key_tracks_hover_only_content_without_invalidating_plain_hover() {
    let child = column([]).width(20).height(20).background(0xff0000).hover_only();
    let tree = column([child]).width(400).height(300).background(0xffffff).paint_layer();
    layout::layout_root(&tree, 400, 300, 0);
    let before = layer_key(&tree, DEFAULT_FG);
    HOVER_IDS.with(|h| { h.borrow_mut().insert(id_of(&tree)); });
    assert_ne!(layer_key(&tree, DEFAULT_FG), before);
    HOVER_IDS.with(|h| h.borrow_mut().clear());
    assert_eq!(layer_key(&tree, DEFAULT_FG), before);
    let plain = column([]).width(400).height(300).background(0xffffff).paint_layer();
    layout::layout_root(&plain, 400, 300, 0);
    let before = layer_key(&plain, DEFAULT_FG);
    HOVER_IDS.with(|h| { h.borrow_mut().insert(id_of(&plain)); });
    assert_eq!(layer_key(&plain, DEFAULT_FG), before);
    HOVER_IDS.with(|h| h.borrow_mut().clear());
}

#[test]
fn default_cursor_override_keeps_interactive_child_cursor() {
    let child = column([]).width(20).height(20).on_click(|| {});
    let tree = column([child]).width(80).height(80).on_click(|| {})
        .cursor(crate::Cursor::Default);
    layout::layout_root(&tree, 80, 80, 0);
    let (mut hand, mut beam) = (false, false);
    hover_walk(&tree, 50, 50, 0, false, &mut Vec::new(), &mut hand, &mut beam);
    assert!(!hand && !beam);
    hover_walk(&tree, 10, 10, 0, false, &mut Vec::new(), &mut hand, &mut beam);
    assert!(hand && !beam);
}

#[test]
fn noninteractive_overlay_preserves_underlying_hover_and_hit() {
    let clicked = signal(false);
    let target = column([]).width(80).height(80).on_click(move || clicked.set(true));
    let overlay = column([]).width(100).height(100).abs_left(0).abs_top(0)
        .z_index(10).pointer_events(false);
    let tree = column([target.clone(), overlay.clone()]);
    layout::layout_root(&tree, 100, 100, 0);
    assert!(hit(&tree, 20, 20, false));
    assert!(clicked.get());
    let mut chain = Vec::new();
    hover_walk(&tree, 20, 20, 0, false, &mut chain, &mut false, &mut false);
    assert!(chain.iter().any(|e| e.id == id_of(&target)));
    assert!(!chain.iter().any(|e| e.id == id_of(&overlay)));
}

#[test]
fn slider_drag_updates_live_value_and_respects_inset_endpoints() {
    let value = signal(-1);
    let released = signal(-1);
    let slider = crate::slider(0, 100, 50, move |v| released.set(v))
        .slider_thumb(18, 4).on_slide(move |v| value.set(v));
    slider.set_rect(Rect { x: 10, y: 10, w: 100, h: 20 });
    assert!(hit(&slider, 19, 15, false));
    assert_eq!(value.get(), 0);
    let Element::Leaf(leaf) = &slider else { panic!() };
    leaf.state.pointer_drag(&leaf.box_, 40, 15);
    assert_eq!(value.get(), 26);
    leaf.state.pointer_drag(&leaf.box_, 101, 15);
    assert_eq!(value.get(), 100);
    assert_eq!(released.get(), -1);
    release(101, 10);
    assert_eq!(released.get(), 100);
}

#[test]
fn stacking_order_matches_hit_hover_and_captured_pointer_down() {
    let clicked = signal(0);
    let captures = signal(0);
    let top = column([crate::label("top")]).width(50).height(50).abs_left(0).abs_top(0)
        .z_index(5).on_pointer_down(move || captures.set(captures.get() + 1))
        .on_click(move || clicked.set(1));
    let lower = column([]).width(50).height(50).abs_left(0).abs_top(0)
        .z_index(1).on_click(move || clicked.set(2));
    let tree = column([top.clone(), lower.clone()]);
    tree.set_rect(Rect { x: 0, y: 0, w: 100, h: 100 });
    for child in [&top, &lower] { child.set_rect(Rect { x: 0, y: 0, w: 50, h: 50 }); }
    assert!(hit(&tree, 10, 10, false));
    assert_eq!(clicked.get(), 1);
    assert_eq!(captures.get(), 1);
    let mut chain = Vec::new();
    hover_walk(&tree, 10, 10, 0, false, &mut chain, &mut false, &mut false);
    assert!(chain.iter().any(|entry| entry.id == id_of(&top)));
    assert!(!chain.iter().any(|entry| entry.id == id_of(&lower)));
    lower.with_box(|s| s.z_index.set(9));
    assert!(hit(&tree, 10, 10, false));
    assert_eq!(clicked.get(), 2);
    assert_eq!(captures.get(), 1);
}

#[test]
fn opaque_layer_key_survives_translation_and_tracks_content() {
    let child = column([]).width(100).height(100).background(0x123456);
    let panel = column([child.clone()]).width(400).height(300).background(0xeeeeee).paint_layer();
    layout::layout_root(&panel, 400, 300, 0);
    let original = layer_key(&panel, DEFAULT_FG).unwrap();
    layout::shift_flow(&panel, 20);
    assert_eq!(layer_key(&panel, DEFAULT_FG), Some(original));
    child.with_box(|s| s.bg.set(Some(0xff0000)));
    assert_ne!(layer_key(&panel, DEFAULT_FG), Some(original));
    child.with_box(|s| s.cold_mut().set(|c| &c.backdrop_blur, 3));
    assert!(layer_key(&panel, DEFAULT_FG).is_none());
    let custom = column([canvas(10, 10, |_| {})]).width(400).height(300).background(0).paint_layer();
    layout::layout_root(&custom, 400, 300, 0);
    assert!(layer_key(&custom, DEFAULT_FG).is_none());
}

#[test]
fn what_lies_under_a_window_veil_keeps_its_revision_while_only_the_veil_changes() {
    let label = crate::label("under").width(80).height(20);
    let panel = column([label.clone()]).width(200).height(100).background(0x202020);
    let veil = column([column([]).width(40).height(40).background(0xffffff)])
        .abs_left(0).abs_top(0).abs_right(0).abs_bottom(0)
        .background(0).background_alpha(0.3).backdrop_blur(2).z_index(5);
    let cover = row([panel.clone(), veil.clone()]).background(0x101010);
    layout::layout_root(&cover, 300, 200, 0);
    let window = Rect { x: 0, y: 0, w: 300, h: 200 };
    let found = || {
        let Element::Container(c) = &cover else { unreachable!() };
        let children = c.children.borrow();
        let ordered: Vec<&Element> = stacked(c, &children).collect();
        underlay(&cover, &ordered, window, 0, DEFAULT_FG)
    };
    let (at, first) = found().expect("the veil is found");
    assert_eq!(at, 1);
    veil.with_box(|s| { s.bg_alpha.set(0.6); s.cold_mut().set(|c| &c.backdrop_blur, 4); });
    assert_eq!(found(), Some((1, first)), "the veil changing keeps what is under it");
    panel.with_box(|s| s.bg.set(Some(0x303030)));
    let (_, second) = found().unwrap();
    assert_ne!(second, first, "a change under the veil is a new revision");
    label.with_box(|s| s.cold_mut().set(|c| &c.backdrop_blur, 3));
    let (_, glass) = found().expect("glass under the veil blurs what the picture holds");
    assert_ne!(glass, second);
    label.with_box(|s| s.cold_mut().set(|c| &c.backdrop_blur, 0));
    veil.with_box(|s| s.cold_mut().set(|c| &c.backdrop_blur, 0));
    assert_eq!(found().map(|(at, _)| at), Some(1), "a scrim fading in has no blur yet");
    veil.with_box(|s| s.bg.set(None));
    assert!(found().is_none(), "a clear layer over the window veils nothing");
    veil.with_box(|s| { s.bg.set(Some(0)); s.cold_mut().set(|c| &c.backdrop_blur, 4); });
    veil.with_box(|s| s.shown.set(false));
    assert!(found().is_none(), "a hidden veil veils nothing");
    veil.with_box(|s| { s.shown.set(true); s.opacity.set(0.4); });
    assert_eq!(found().map(|(at, _)| at), Some(1), "a backdrop fading as a whole still veils");
}

#[test]
fn what_lies_under_a_veil_is_kept_from_its_first_paint_unless_the_window_changes() {
    let last = |cover, frame, revision| Underlay { cover, below: Vec::new(), frame, revision };
    assert!(keeps_at_once(None, 1, 10, 100), "a veil that has just come up");
    assert!(keeps_at_once(Some(&last(2, 10, 100)), 1, 10, 100), "another cover's veil");
    assert!(keeps_at_once(Some(&last(1, 10, 100)), 1, 10, 100), "the same picture again");
    assert!(keeps_at_once(Some(&last(1, 10, 100)), 1, 10, 101), "a change under it in the same window");
    assert!(!keeps_at_once(Some(&last(1, 10, 100)), 1, 11, 101), "a window being resized waits");
}

#[test]
fn a_backdrop_fading_over_a_kept_underlay_keeps_one_picture_for_all_the_fade() {
    let window = Rect { x: 0, y: 0, w: 300, h: 200 };
    let backdrop = column([]).abs_left(0).abs_top(0).abs_right(0).abs_bottom(0)
        .background(0).background_alpha(0.64).backdrop_blur(4).opacity(0.2);
    let cover = row([column([]).width(200).height(100), backdrop.clone()]).background(0x101010);
    layout::layout_root(&cover, 300, 200, 0);
    let key = |underlay| kept_veil_key(&backdrop, underlay, 0, DEFAULT_FG, window);
    let (first, bounds, opacity) = key(7).expect("a fading blur over the window is kept");
    assert!(bounds == window && opacity == 0.2);
    backdrop.with_box(|s| s.opacity.set(0.7));
    assert_eq!(key(7).map(|k| k.0), Some(first), "the fade alone keeps the picture");
    assert_ne!(key(8).map(|k| k.0), Some(first), "what is under it changing makes it again");
    backdrop.with_box(|s| s.bg_alpha.set(0.6));
    assert_ne!(key(7).map(|k| k.0), Some(first), "so does its own look");
    backdrop.with_box(|s| s.opacity.set(1.0));
    assert!(key(7).is_none(), "at rest it paints as it always did");
    backdrop.with_box(|s| { s.opacity.set(0.5); s.cold_mut().set(|c| &c.backdrop_blur, 0); });
    assert!(key(7).is_none(), "a tint alone costs nothing to paint again");
    let holding = column([column([]).width(40).height(40).background(0xffffff)])
        .abs_left(0).abs_top(0).abs_right(0).abs_bottom(0).background(0).backdrop_blur(4).opacity(0.5);
    layout::layout_root(&row([holding.clone()]), 300, 200, 0);
    assert!(kept_veil_key(&holding, 7, 0, DEFAULT_FG, window).is_none(), "what it holds would fade with it");
}

#[test]
fn only_what_happens_under_the_veil_stirs_what_was_kept_under_it() {
    let label = crate::label("under").width(80).height(20);
    let panel = column([label.clone()]).width(200).height(100);
    let row_in_veil = crate::label("row").width(80).height(20);
    let veil = column([column([row_in_veil.clone()])]).abs_left(0).abs_top(0).abs_right(0).abs_bottom(0)
        .background(0).backdrop_blur(4).z_index(5);
    let cover = row([panel.clone(), veil.clone()]).background(0x101010);
    let root = column([cover.clone()]);
    link_children(&root);
    let id = id_of(&cover);
    UNDERLAY.with(|u| *u.borrow_mut() = Some(Underlay { cover: id, below: vec![panel.clone()], frame: 0, revision: 0 }));
    UNDERLAY_COVER.set(id);
    UNDERLAY_STIRRED.set(false);
    stir_kept_at(&row_in_veil);
    stir_kept_at(&veil);
    assert!(!UNDERLAY_STIRRED.get(), "the veil and what it holds leave the underlay alone");
    stir_kept_at(&label);
    assert!(UNDERLAY_STIRRED.get(), "a change under the veil is seen");
    UNDERLAY_STIRRED.set(false);
    let placed = |el: &Element| Touch::Placed { el: el.clone(), old: Rect { x: 0, y: 0, w: 80, h: 20 }, bar: None, fades: [0; 4] };
    stir_touched_under_veil(&[placed(&row_in_veil)]);
    assert!(!UNDERLAY_STIRRED.get(), "a layout in the veil leaves what is under it alone");
    stir_touched_under_veil(&[placed(&label)]);
    assert!(UNDERLAY_STIRRED.get(), "a layout that placed something under the veil is seen");
    forget_underlay();
    stir_kept_at(&label);
    assert!(!UNDERLAY_STIRRED.get(), "with nothing kept there is nothing to stir");
}

#[test]
fn a_kept_layer_is_looked_at_again_only_once_something_it_holds_stirs() {
    let child = column([]).width(100).height(100).background(0x123456);
    let card = column([child.clone()]).width(400).height(300).background(0xeeeeee).paint_layer();
    let root = column([card.clone()]);
    link_children(&root);
    layout::layout_root(&root, 800, 600, 0);
    let first = kept_layer_key(&card, DEFAULT_FG, false).unwrap();
    child.with_box(|s| s.bg.set(Some(0xff0000)));
    assert_eq!(kept_layer_key(&card, DEFAULT_FG, false), Some(first), "trusted until something stirs");
    stir_kept_at(&child);
    let second = kept_layer_key(&card, DEFAULT_FG, false).unwrap();
    assert_ne!(second, first, "a stir from inside looks again");
    assert_eq!(second, layer_key(&card, DEFAULT_FG).unwrap());
    card.with_box(|s| s.bg.set(Some(0x000000)));
    let third = kept_layer_key(&card, DEFAULT_FG, false).unwrap();
    assert_ne!(third, second, "its own look is read every time");
    // A signal set after the pass (a hover) marks work its pass runs only in the next frame.
    stir_kept_at(&child);
    child.link().dirty.set(true);
    card.link().dirty.set(true);
    assert_eq!(kept_layer_key(&card, DEFAULT_FG, false), Some(third), "looked at before the work ran");
    child.with_box(|s| s.bg.set(Some(0x00ff00)));
    child.link().dirty.set(false);
    card.link().dirty.set(false);
    assert_ne!(kept_layer_key(&card, DEFAULT_FG, false), Some(third), "the stir stood until the work ran");
    unwatch_layer(&card);
    assert!(LAYER_WATCH.with(|watch| watch.borrow().is_empty()));
}

#[test]
fn a_layer_whose_own_blur_is_drawn_apart_is_kept_and_its_children_still_decide() {
    let child = column([]).width(100).height(100).background(0x123456);
    let card = column([child.clone()]).width(400).height(300)
        .background(0xeeeeee).background_alpha(0.8).backdrop_blur(16).paint_layer();
    layout::layout_root(&card, 400, 300, 0);
    assert!(layer_key(&card, DEFAULT_FG).is_none(), "drawn inside the layer, the blur goes stale");
    let kept = layer_key_with(&card, DEFAULT_FG, true).expect("the rest can be kept");
    child.with_box(|s| s.bg.set(Some(0xff0000)));
    assert_ne!(layer_key_with(&card, DEFAULT_FG, true), Some(kept));
    child.with_box(|s| s.cold_mut().set(|c| &c.backdrop_blur, 3));
    assert!(layer_key_with(&card, DEFAULT_FG, true).is_none());
}

#[test]
fn indexed_scroll_candidates_match_full_bounds_after_moves_and_relayout() {
    let scroll = signal(0);
    let rows: Vec<_> = (0..1000).map(|_| column([
        canvas(20, 20, |_| {}), canvas(8, 8, |_| {}).abs_top(-6),
    ])).collect();
    let tree = column(rows).height(100).scrollable(scroll);
    layout::layout_root(&tree, 80, 100, 0);
    let Element::Container(c) = &tree else { unreachable!() };
    for offset in [0, 1, 13, 100, 9000, 19000] {
        layout::set_scroll(c, offset);
        let children = c.children.borrow();
        let clip = Rect { x: 0, y: 0, w: 80, h: 100 };
        let range = child_range(c, &children, clip);
        assert!(range.len() < 10, "candidate count {}", range.len());
        for (i, child) in children.iter().enumerate() {
            if intersects(union_rect(child), clip) { assert!(range.contains(&i)); }
        }
    }
    scroll.set(400);
    layout::layout_root(&tree, 100, 150, 0);
    let children = c.children.borrow();
    let clip = Rect { x: 0, y: 0, w: 100, h: 100 };
    let range = child_range(c, &children, clip);
    for (i, child) in children.iter().enumerate() {
        if intersects(union_rect(child), clip) { assert!(range.contains(&i)); }
    }
}

#[test]
fn index_falls_back_for_out_of_order_absolute_children() {
    let scroll = signal(0);
    let mut rows: Vec<_> = (0..40).map(|_| canvas(20, 20, |_| {})).collect();
    rows.push(canvas(10, 10, |_| {}).abs_top(2));
    let tree = column(rows).height(100).scrollable(scroll);
    layout::layout_root(&tree, 80, 100, 0);
    let Element::Container(c) = &tree else { unreachable!() };
    let children = c.children.borrow();
    assert_eq!(child_range(c, &children, Rect { x: 0, y: 0, w: 80, h: 100 }), 0..41);
}

#[test]
fn child_index_rebuilds_when_the_child_list_changes() {
    let tree = column((0..40).map(|_| canvas(20, 20, |_| {})).collect::<Vec<_>>()).height(100).scrollable(signal(0));
    layout::layout_root(&tree, 80, 100, 0);
    let Element::Container(c) = &tree else { unreachable!() };
    let clip = Rect { x: 0, y: 0, w: 80, h: 100 };
    assert!(child_range(c, &c.children.borrow(), clip).len() < 10);
    c.children.borrow_mut().truncate(3);
    assert_eq!(child_range(c, &c.children.borrow(), clip), 0..3);
}

#[test]
fn only_shown_and_stacking_changes_rerun_the_modal_focus_check() {
    let (tall, open, z) = (signal(10), signal(true), signal(0));
    let el = column([]).height(move || tall.get()).shown(move || open.get()).z_index(move || z.get());
    STRUCTURE.set(false);
    tall.set(20);
    el.update_properties();
    assert!(!STRUCTURE.replace(false), "a height change cannot put a modal over the focus");
    open.set(false);
    el.update_properties();
    assert!(STRUCTURE.replace(false));
    z.set(5);
    el.update_properties();
    assert!(STRUCTURE.replace(false));
    let on = signal(false);
    let el = column([]).modal(move || on.get());
    el.update_properties();
    STRUCTURE.set(false);
    on.set(true);
    el.update_properties();
    assert!(STRUCTURE.replace(false));
}

#[test]
fn backdrop_damage_ignores_blurs_out_of_reach() {
    let header = column([]).height(40).backdrop_blur(10);
    let rows: Vec<_> = (0..300).map(|_| canvas(50, 20, |_| {})).collect();
    let root = column([header, column(rows).height(360).scrollable(signal(0))]).width(200).height(400);
    mounted(&root);
    layout::layout_root(&root, 200, 400, 0);
    let reach = raster::blur_support(10);
    let window = Rect { x: 0, y: 0, w: 200, h: 400 };
    let far = Rect { x: 0, y: 300, w: 200, h: 20 };
    let mut damage = far;
    // Out of reach of the header's blur, the damage stays as it was.
    grow_under_blurs(&root, &mut damage, reach, window);
    assert_eq!(damage, far);
    // Within it, the damage takes in what the blur shows.
    let near = Rect { x: 0, y: 45, w: 200, h: 10 };
    let mut damage = near;
    grow_under_blurs(&root, &mut damage, reach, window);
    assert!(damage.y <= 0 && damage.y + damage.h >= 55, "the header samples the damage below it: {damage:?}");
}

#[test]
fn damage_grows_under_the_blurs_it_asks_as_far_as_the_walk_over_the_tree_grew_it() {
    let open = signal(true);
    let rows: Vec<_> = (0..40).map(|_| column([]).height(30)).collect();
    let list = column(rows).flex(1).stretch().scrollable(signal(0));
    let glass = column([]).height(40).abs_left(0).abs_top(0).abs_right(0).backdrop_blur(8);
    let panel = column([column([]).height(80).backdrop_blur(12)]).width(120).abs_right(0).abs_top(100);
    let hidden = column([column([]).height(30).backdrop_blur(6)]).abs_left(0).abs_top(200).abs_right(0)
        .visible(move || open.get());
    let covered = column([column([]).height(50).background(0x202020)]).height(50).width(100)
        .abs_left(10).abs_bottom(0).backdrop_blur(6);
    let root = column([list, glass, panel, hidden, covered]).width(400).height(400).background(0x101010);
    mounted(&root);
    layout::layout_root(&root, 400, 400, 0);
    let window = Rect { x: 0, y: 0, w: 400, h: 400 };
    let reach = raster::blur_support(12);
    let compare = |label: &str| {
        for y in (0..400).step_by(25) {
            for x in (0..400).step_by(50) {
                let start = Rect { x, y, w: 30, h: 12 };
                let mut walked = start;
                loop {
                    let old = walked;
                    grow_under_blurs_walk(&root, &mut walked, reach, window);
                    if old == walked { break; }
                }
                let mut asked = start;
                grow_under_blurs(&root, &mut asked, reach, window);
                assert_eq!(walked, asked, "{label}: {start:?} grew to {walked:?} walking, to {asked:?} asking");
            }
        }
    };
    compare("all shown");
    open.set(false);
    pass(&root, false);
    compare("one hidden");
}

#[test]
fn layout_state_skips_what_cannot_paint_and_damages_rows_moving_into_view() {
    let first = signal(20);
    let spacer = column([]).height(move || first.get());
    let mut rows: Vec<_> = vec![spacer.clone()];
    rows.extend((0..300).map(|_| column([canvas(50, 18, |_| {})]).height(20)));
    let list = column(rows).width(100).height(100).scrollable(signal(0));
    let root = column([list.clone()]).width(100).height(300);
    layout::layout_root(&root, 100, 300, 0);
    let window = Rect { x: 0, y: 0, w: 100, h: 300 };
    let mut before = IdMap::default();
    collect_layout_state(&root, window, 0, &mut before, &[]);
    // root, list, the spacer and about five rows of two elements, not 600 rows.
    assert!(before.len() < 20, "{} entries", before.len());
    let Element::Container(c) = &list else { unreachable!() };
    let entering = c.children.borrow()[5].clone();
    assert!(!before.contains_key(&id_of(&entering)));
    first.set(0);
    spacer.update_properties();
    for el in [&spacer, &list, &root] {
        let Element::Container(c) = el else { unreachable!() };
        c.layout_key.set(None);
        c.natural_h.set(None);
    }
    layout::layout_root(&root, 100, 300, 0);
    let mut after = IdMap::default();
    collect_layout_state(&root, window, 0, &mut after, &[]);
    assert!(after.contains_key(&id_of(&entering)), "the row below the fold moved up into view");
}

#[test]
fn scroll_anchor_preserves_reading_position_and_respects_explicit_scroll() {
    let scroll = signal(30);
    let children: Vec<_> = (0..6).map(|_| canvas(40, 20, |_| {})).collect();
    let visible = children[1].clone();
    let tree = column(children)
        .height(40)
        .scrollable(scroll)
        .stick_to_bottom(0);
    layout::layout_root(&tree, 100, 100, 0);
    let original_y = visible.rect().y;
    let mut anchors = Vec::new();
    capture_scroll(&tree, &mut anchors);
    let Element::Container(c) = &tree else {
        panic!()
    };
    c.children.borrow_mut().insert(0, canvas(40, 20, |_| {}));
    c.layout_key.set(None);
    layout::layout_root(&tree, 100, 100, 0);
    restore_scroll(&tree, anchors, &mut damage::Damage::new());
    assert_eq!(scroll.get(), 50);
    assert_eq!(visible.rect().y, original_y);

    let mut anchors = Vec::new();
    capture_scroll(&tree, &mut anchors);
    scroll.set(0);
    c.children.borrow_mut().insert(0, canvas(40, 20, |_| {}));
    c.layout_key.set(None);
    layout::layout_root(&tree, 100, 100, 0);
    restore_scroll(&tree, anchors, &mut damage::Damage::new());
    assert_eq!(scroll.get(), 0);
}

#[test]
fn a_wheel_glide_goes_on_when_content_above_the_view_grows() {
    let scroll = signal(30);
    let children: Vec<_> = (0..6).map(|_| canvas(40, 20, |_| {})).collect();
    let tree = column(children).height(40).scrollable(scroll);
    layout::layout_root(&tree, 100, 100, 0);
    let Element::Container(c) = &tree else { panic!() };
    // Gliding up from 30, with 20px left to go.
    let glide = |last| ScrollAnimation {
        node: Rc::downgrade(c),
        curve: crate::scroll::Curve::new(30.0, 10.0),
        started: Instant::now(),
        last,
    };
    let grow = || {
        let mut anchors = Vec::new();
        capture_scroll(&tree, &mut anchors);
        c.children.borrow_mut().insert(0, canvas(40, 20, |_| {}));
        c.layout_key.set(None);
        layout::layout_root(&tree, 100, 100, 0);
        restore_scroll(&tree, anchors, &mut damage::Damage::new());
    };
    SCROLLS.with(|s| *s.borrow_mut() = vec![glide(30)]);
    grow();
    assert_eq!(scroll.get(), 50, "the view stayed over what it showed");
    let (target, last) = SCROLLS.with(|s| (s.borrow()[0].curve.target, s.borrow()[0].last));
    assert_eq!((target, last), (30.0, 50), "and the glide still has 20px to go");

    // A glide that had lost the scroll before the content moved is not picked up again.
    SCROLLS.with(|s| *s.borrow_mut() = vec![glide(7)]);
    grow();
    assert_eq!(scroll.get(), 70);
    assert!(SCROLLS.with(|s| s.borrow().is_empty()));
}

#[test]
fn a_row_leaving_a_list_damages_its_place_in_the_frame_that_drops_it() {
    let items = signal(vec![1u32, 2, 3]);
    let list = column([]).each(move || items.get(), |item| *item, |_| canvas(40, 20, |_| {}));
    let tree = column([list]);
    mounted(&tree);
    layout::layout_root(&tree, 100, 100, 0);
    WIDGET_DAMAGE.with(|damage| damage.borrow_mut().rects.clear());
    items.set(vec![1, 2]);
    let mut dmg = damage::Damage::new();
    update_node(&tree, &mut dmg, &mut false, &mut Vec::new(), &mut Vec::new(), false);
    take_late_damage(&mut dmg);
    let third = Rect { x: 0, y: 40, w: 40, h: 20 };
    let covers = |d: &Rect| d.x <= third.x && d.y <= third.y && d.x + d.w >= third.x + third.w && d.y + d.h >= third.y + third.h;
    assert!(dmg.rects.iter().any(covers), "where the third row was: {} rects", dmg.rects.len());
    assert!(WIDGET_DAMAGE.with(|damage| damage.borrow().rects.is_empty()), "nothing is left for a frame of its own");
}

#[test]
fn scroll_anchor_falls_back_to_the_next_visible_survivor_on_removal() {
    let scroll = signal(30);
    let rows: Vec<_> = (0..8).map(|_| canvas(40, 20, |_| {})).collect();
    let survivor = rows[2].clone();
    let tree = column(rows).height(50).scrollable(scroll);
    layout::layout_root(&tree, 100, 100, 0);
    let original_y = survivor.rect().y;
    let mut anchors = Vec::new();
    capture_scroll(&tree, &mut anchors);
    let Element::Container(c) = &tree else { panic!() };
    c.children.borrow_mut().remove(1);
    c.layout_key.set(None);
    layout::layout_root(&tree, 100, 100, 0);
    restore_scroll(&tree, anchors, &mut damage::Damage::new());
    assert_eq!(scroll.get(), 10);
    assert_eq!(survivor.rect().y, original_y);
}

#[test]
fn scroll_follow_only_tracks_the_bottom_when_reader_is_near_it() {
    let scroll = signal(80);
    let tree = column((0..6).map(|_| canvas(40, 20, |_| {})))
        .height(40)
        .scrollable(scroll)
        .stick_to_bottom(5);
    layout::layout_root(&tree, 100, 100, 0);
    let Element::Container(c) = &tree else {
        panic!()
    };
    let mut anchors = Vec::new();
    capture_scroll(&tree, &mut anchors);
    c.children.borrow_mut().push(canvas(40, 20, |_| {}));
    c.layout_key.set(None);
    layout::layout_root(&tree, 100, 100, 0);
    restore_scroll(&tree, anchors, &mut damage::Damage::new());
    assert_eq!(scroll.get(), 100);

    scroll.set(20);
    c.layout_key.set(None);
    layout::layout_root(&tree, 100, 100, 0);
    let mut anchors = Vec::new();
    capture_scroll(&tree, &mut anchors);
    c.children.borrow_mut().push(canvas(40, 20, |_| {}));
    c.layout_key.set(None);
    layout::layout_root(&tree, 100, 100, 0);
    restore_scroll(&tree, anchors, &mut damage::Damage::new());
    assert_eq!(scroll.get(), 20);
}

#[test]
fn reactive_changes_schedule_work_and_equal_writes_do_not() {
    let value = signal(0);
    let label = crate::text(move || value.get().to_string());
    DIRTY.set(false);
    value.set(0);
    assert!(!DIRTY.get());
    value.set(1);
    assert!(DIRTY.replace(false));
    drop(label);
    value.set(2);
    assert!(!DIRTY.get());
}

#[test]
fn unbound_input_edits_and_caret_changes_schedule_work() {
    let el = crate::input("invalidation-test", "", "");
    el.with_leaf::<crate::element::InputNode, _>(|_, input| {
        DIRTY.set(false);
        input.handle_char('a');
        assert!(DIRTY.replace(false));
        input.handle_key(0x25, false, false);
        assert!(DIRTY.get());
    })
    .unwrap();
}

#[test]
fn scroll_copy_requires_an_unobstructed_plain_surface() {
    let viewport = column([canvas(80, 300, |_| {})]).height(100).scrollable(signal(0));
    let overlay = column([]).width(20).height(20).abs_top(10).abs_left(10);
    let shown = signal(false);
    let tree = column([viewport.clone(), overlay.visible(move || shown.get())]);
    layout::layout_root(&tree, 100, 100, 0);
    let Element::Container(c) = &viewport else { panic!() };
    assert_eq!(scroll_layer(&tree, c, c.rect.get()), Some(true));
    shown.set(true);
    let mut dmg = damage::Damage::new();
    let mut relayout = false;
    update_node(&tree, &mut dmg, &mut relayout, &mut Vec::new(), &mut Vec::new(), true);
    layout::layout_root(&tree, 100, 100, 0);
    assert_eq!(scroll_layer(&tree, c, c.rect.get()), Some(false));
    shown.set(false);
    update_node(&tree, &mut dmg, &mut relayout, &mut Vec::new(), &mut Vec::new(), true);
    c.radius.set(4);
    assert_eq!(scroll_layer(&tree, c, c.rect.get()), Some(false));
}

#[test]
fn visibility_invalidates_ancestor_layout_and_natural_width() {
    let shown = signal(true);
    let sibling = canvas(10, 10, |_| {});
    let branch = column([canvas(30, 20, |_| {}).visible(move || shown.get()), sibling.clone()]);
    let tree = row([branch]);
    assert_eq!(layout::natural_w(&tree), 30);
    layout::layout_root(&tree, 100, 100, 0);
    assert_eq!(sibling.rect().y, 20);
    shown.set(false);
    let mut damage = damage::Damage::new();
    let mut relayout = false;
    update_node(&tree, &mut damage, &mut relayout, &mut Vec::new(), &mut Vec::new(), true);
    assert!(relayout);
    assert_eq!(layout::natural_w(&tree), 10);
    layout::layout_root(&tree, 100, 100, 0);
    assert_eq!(sibling.rect().y, 0);
}

#[test]
fn scroll_signal_invalidates_cached_ancestors() {
    let scroll = signal(20);
    let leaf = canvas(10, 100, |_| {});
    let viewport = column([leaf.clone()]).height(40).scrollable(scroll);
    let tree = column([viewport]);
    layout::layout_root(&tree, 100, 100, 0);
    assert_eq!(leaf.rect().y, -20);
    DIRTY.set(false);
    scroll.set(30);
    assert!(DIRTY.get());
    let mut damage = damage::Damage::new();
    let mut relayout = false;
    update_node(&tree, &mut damage, &mut relayout, &mut Vec::new(), &mut Vec::new(), true);
    assert!(relayout);
    layout::layout_root(&tree, 100, 100, 0);
    assert_eq!(leaf.rect().y, -30);
}

#[test]
fn headless_click_and_context_menu_dispatch_through_layout_tree() {
    let clicked = signal(0);
    let ctx_pos = signal(None);
    let child_ctx = signal(0);
    let btn = crate::button("ok", move || clicked.set(clicked.get() + 1))
        .width(60)
        .height(30)
        .on_context_menu(move |_, _| child_ctx.set(child_ctx.get() + 1));
    let lbl = crate::label("inside").width(60).height(20);
    let panel = column([btn, lbl])
        .width(100)
        .height(100)
        .on_context_menu(move |x, y| ctx_pos.set(Some((x, y))));
    let root = column([panel]);
    layout_tree(&root, 200, 200);

    assert!(click_at(&root, 20, 10));
    assert_eq!(clicked.get(), 1);
    assert_eq!(last_click(), Some((20, 10)));

    // Right-clicking child with handler consumes it without bubbling to panel.
    assert!(context_menu_at(&root, 20, 10));
    assert_eq!(child_ctx.get(), 1);
    assert_eq!(ctx_pos.get(), None);

    // Right-clicking child without handler bubbles up to panel.
    assert!(context_menu_at(&root, 20, 40));
    assert_eq!(ctx_pos.get(), Some((20, 40)));

    // Clicking outside panel does not hit.
    assert!(!context_menu_at(&root, 150, 150));
    assert!(!click_at(&root, 150, 150));
}

#[test]
fn tab_walks_what_takes_the_focus_in_tree_order_and_keys_go_to_the_focused_element() {
    let keys = signal(Vec::new());
    let rail = crate::label("rail").width(60).height(20).focusable("rail").on_key(move |vk, _, _| {
        keys.set([keys.get(), vec![vk]].concat());
        vk == 0x28
    });
    let field = crate::input("field-focus-test", signal(String::new()), "").width(60).height(20);
    let hidden = crate::label("hidden").focusable("hidden").visible(|| false);
    let holder_keys = signal(Vec::new());
    let panel = column([rail, field, hidden, crate::label("plain").width(60).height(20).focusable("plain")])
        .on_key(move |vk, _, _| {
            holder_keys.set([holder_keys.get(), vec![vk]].concat());
            true
        });
    let root = column([panel]);
    mounted(&root);
    layout_tree(&root, 200, 200);
    let order: Vec<String> = focus_order(&root).iter().map(|(k, ..)| k.to_string()).collect();
    assert_eq!(order, ["rail", "field-focus-test", "plain"]);
    crate::element::blur();
    let ring = crate::element::focus_ring();
    assert!(focus_next_in(&root, false));
    assert_eq!(crate::element::focus_key().as_deref(), Some("rail"));
    assert_eq!(ring.get().as_deref(), Some("rail"), "focused from the keyboard: ring");
    assert!(focus_next_in(&root, true));
    assert_eq!(crate::element::focus_key().as_deref(), Some("plain"), "Shift+Tab wraps to the last");
    assert!(focus_next_in(&root, false));
    assert_eq!(crate::element::focus_key().as_deref(), Some("rail"));
    // ArrowDown is the rail's; Enter goes up to its holder.
    let el = focusable_element(&root, "rail");
    assert!(bubble_key(el.clone(), 0x28, false, false));
    assert_eq!(crate::popup::event_rect(), focusable_element(&root, "rail").unwrap().rect(), "a menu opened by the key anchors to it");
    assert!(bubble_key(el, 0x0D, false, false));
    assert_eq!((keys.get(), holder_keys.get()), (vec![0x28, 0x0D], vec![0x0D]));
    // A press gives the focus to what takes it under the pointer, with no ring.
    assert!(matches!(focusable_at(&root, 10, 50), FocusAt::Element(k) if &*k == "plain"));
    assert!(matches!(focusable_at(&root, 10, 30), FocusAt::Input));
    assert!(matches!(focusable_at(&root, 150, 150), FocusAt::Nothing));
    crate::element::note_modality(false);
    assert_eq!(ring.get(), None);
    crate::element::blur();
}

#[test]
fn enter_and_space_press_the_focused_button() {
    let presses = signal(0);
    let button = crate::label("send").focusable("send").on_click(move || presses.set(presses.get() + 1));
    assert!(press_key(&button, crate::key::ENTER, false));
    assert!(press_key(&button, crate::key::SPACE, false));
    assert!(!press_key(&button, crate::key::ENTER, true), "Ctrl+Enter is a shortcut");
    assert!(!press_key(&button, crate::key::DOWN, false));
    assert!(!press_key(&crate::label("list").focusable("list"), crate::key::ENTER, false));
    assert_eq!(presses.get(), 2);
}

#[test]
fn presses_at_one_place_count_up_and_a_key_counts_none() {
    assert_eq!(count_press(10, 10, 1), 1);
    assert_eq!(count_press(12, 9, 1), 2);
    assert_eq!(count_press(12, 9, 1), 3);
    assert_eq!(count_press(40, 9, 1), 1, "elsewhere starts again");
    assert_eq!(count_press(200, 9, 2), 2, "the system called it a double click");
    assert_eq!(click_count(), 2);
    no_click();
    assert_eq!(click_count(), 0);
}

#[test]
fn a_change_of_focus_is_told_to_both_ends() {
    let told = signal(Vec::new());
    let note = move |name: &'static str| move |on: bool| told.update(|t| t.push((name, on)));
    let one = crate::label("one").focusable("focus-one").on_focus_change(note("one"));
    let two = crate::label("two").focusable("focus-two").on_focus_change(note("two"));
    element::focus("focus-one");
    crate::watch::settle();
    element::focus("focus-two");
    crate::watch::settle();
    element::blur();
    crate::watch::settle();
    assert_eq!(told.get(), [("one", true), ("one", false), ("two", true), ("two", false)]);
    drop((one, two));
}

#[test]
fn window_keys_go_to_what_is_painted_last() {
    let told = signal(Vec::new());
    let layer = |name: &'static str, takes: bool| {
        column([]).size(100).on_window_key(move |_| {
            told.set([told.get(), vec![name]].concat());
            takes
        })
    };
    let open = signal(true);
    let shaded = signal(false);
    let menu = layer("menu", true).abs_left(0).abs_top(0).z_index(9).visible(move || open.get());
    let inside = layer("inside", false);
    let page = column([inside]).on_window_key(move |_| {
        told.set([told.get(), vec!["page"]].concat());
        false
    });
    let modal = column([]).size(100).modal(true).abs_left(0).abs_top(0).z_index(5).visible(move || shaded.get());
    let root = column([menu, page, modal]);
    mounted(&root);
    layout_tree(&root, 200, 200);
    let press = || {
        told.set(Vec::new());
        window_keys_in(&root).iter().any(|key| (key.f)(crate::key::ESCAPE));
        told.get()
    };
    assert_eq!(press(), ["menu"], "the one on top takes it");
    open.set(false);
    pass(&root, false);
    assert_eq!(press(), ["inside", "page"], "then what holds it");
    shaded.set(true);
    pass(&root, false);
    assert!(press().is_empty(), "a modal covers both");
}

#[test]
fn an_aux_click_goes_to_the_innermost_taker_over_press_and_release() {
    use crate::element::AuxButton;
    let tab = signal(Vec::new());
    let panel = signal(Vec::new());
    let first = crate::label("tab").width(60).height(30).on_aux_click(move |b| {
        tab.set([tab.get(), vec![b]].concat());
        b == AuxButton::Middle
    });
    let second = crate::label("other").width(60).height(30);
    let strip = column([first, second])
        .width(100)
        .height(100)
        .on_aux_click(move |b| {
            panel.set([panel.get(), vec![b]].concat());
            true
        });
    let root = column([strip]);
    layout_tree(&root, 200, 200);
    let aux = |b, down: (i32, i32), up: (i32, i32)| {
        note_aux_down(b, down.0, down.1);
        aux_up_at(&root, b, up.0, up.1)
    };
    assert!(aux(AuxButton::Middle, (10, 10), (12, 12)));
    assert_eq!((tab.get(), panel.get()), (vec![AuxButton::Middle], vec![]));
    // Not taken by the tab: its holder gets it.
    assert!(aux(AuxButton::Back, (10, 10), (10, 10)));
    assert_eq!((tab.get().len(), panel.get()), (2, vec![AuxButton::Back]));
    // Pressed on one tab, released on the other: only what holds both is asked.
    assert!(aux(AuxButton::Middle, (10, 10), (10, 40)));
    assert_eq!((tab.get().len(), panel.get().len()), (2, 2));
    // A release with no press, or outside everything, is nothing.
    assert!(!aux_up_at(&root, AuxButton::Forward, 10, 10));
    assert!(!aux(AuxButton::Forward, (150, 150), (150, 150)));
}

#[test]
fn a_backdrop_under_a_dialog_that_is_its_sibling_leaves_the_dialog_to_scroll_and_repaint_alone() {
    let content = column([column([]).width(300).height(2000)]).flex(1).stretch()
        .background(0x0b0b0c).scrollable(signal(0));
    let card = column([column([]).height(48), content.clone()]).width(600).height(400).background(0x0b0b0c);
    let fill = |el: Element| el.abs_left(0).abs_top(0).abs_right(0).abs_bottom(0);
    let backdrop = fill(column([])).background(0).background_alpha(0.64).backdrop_blur(4);
    let dialog = fill(column([card.clone()])).items_center().justify_center();
    let app = column([]).width(200).background(0x202020);
    let build = |order: [Element; 2]| {
        let [first, second] = order;
        let root = row([app.clone(), first, second]).background(0);
        mounted(&root);
        layout::layout_root(&root, 1000, 800, 0);
        root
    };
    let window = Rect { x: 0, y: 0, w: 1000, h: 800 };
    let reach = raster::blur_support(4);
    let Element::Container(c) = &content else { unreachable!() };
    {
        let root = build([backdrop.clone(), dialog.clone()]);
        let r = content.rect();
        assert!(scroll_backdrop_safe(&root, r, c, &[]), "the card lies between the backdrop and what scrolls");
        assert!(scroll_region(&root, c, r, -40).is_some(), "the step moves the picture");
        let inside = Rect { x: r.x + 10, y: r.y + 10, w: 50, h: 20 };
        let mut damage = inside;
        grow_under_blurs(&root, &mut damage, reach, window);
        assert_eq!(damage, inside, "the card hides the backdrop there: {damage:?}");
        let mut walked = inside;
        grow_under_blurs_walk(&root, &mut walked, reach, window);
        assert_eq!(walked, inside);
        let mut beside = Rect { x: 10, y: 10, w: 20, h: 20 };
        grow_under_blurs(&root, &mut beside, reach, window);
        assert_eq!(beside, window, "where the backdrop shows, all of it is blurred again");
    }
    let root = build([dialog.clone(), backdrop.clone()]);
    let r = content.rect();
    assert!(!scroll_backdrop_safe(&root, r, c, &[]), "a blur painted over the dialog samples what moves");
    let mut damage = Rect { x: r.x + 10, y: r.y + 10, w: 50, h: 20 };
    grow_under_blurs(&root, &mut damage, reach, window);
    assert_eq!(damage, window, "and what changes under it");
}

#[test]
fn rounded_or_ringed_ancestors_keep_the_scroll_copy_inside_their_edges() {
    let content = column([column([]).width(300).height(2000)]).flex(1).stretch()
        .background(0x0b0b0c).scrollable(signal(0));
    let pane = column([column([]).height(48), content.clone()]).flex(1).stretch().background(0x0b0b0c);
    let card = row([column([]).width(200), pane.clone()]).flex(1).stretch()
        .background(0x0b0b0c).radius(16).border(1, 0x333333).overflow_hidden();
    let overlay = column([card.clone()]).flex(1).stretch().background(0x000000).background_alpha(0.64).backdrop_blur(6);
    let root = column([overlay.clone()]).background(0);
    link_children(&root);
    layout::layout_root(&root, 1800, 1000, 0);
    let Element::Container(c) = &content else { unreachable!() };
    let r = content.rect();
    assert!(shows_in(&overlay, &root, r));
    assert!(scroll_backdrop_safe(&root, r, c, &[]), "a blur behind an opaque card cannot sample scrolled pixels");
    let copy = scroll_region(&root, c, r, -40).expect("rounded ancestor must not disable scroll copy");
    let edge = card.rect();
    assert!(copy.x + copy.w <= edge.x + edge.w - 1 && copy.y + copy.h <= edge.y + edge.h - 17);

    // Damage inside the card's interior (even near the bottom edge, away from corners)
    // is occluded by the opaque card and does not need to repaint the blurred backdrop.
    let viewport = Rect { x: 0, y: 0, w: 1800, h: 1000 };
    let bottom_item = Rect { x: edge.x + 300, y: edge.y + edge.h - 12, w: 400, h: 10 };
    assert!(opaque_descendant_covers(&overlay, bottom_item, viewport, false));
    let (cover, _, _, _) = find_opaque_cover(&root, bottom_item, viewport, 0, DEFAULT_FG, false, false)
        .expect("opaque modal interior must resolve to a direct subtree cover");
    assert!(cover.same(&content) || cover.same(&pane) || cover.same(&card));

    // Damage overlapping a rounded corner is NOT covered by the card's opaque interior.
    let corner = Rect { x: edge.x + edge.w - 10, y: edge.y + edge.h - 10, w: 10, h: 10 };
    assert!(!opaque_descendant_covers(&overlay, corner, viewport, false));
    assert!(find_opaque_cover(&root, corner, viewport, 0, DEFAULT_FG, false, false).is_none());
}

#[test]
fn a_scroll_moves_the_picture_under_what_is_painted_over_it() {
    let list = column([column([]).height(2000)]).flex(1).stretch().scrollable(signal(0));
    let tick = || column([]).width(12).height(2).background(0x808080);
    let rail = column([tick(), column([]).height(96), tick()]).width(28).abs_left(4).abs_top(16);
    let card = column([]).width(80).height(60).abs_right(10).abs_top(10).background(0x202020);
    let empty = column([column([])]).abs_left(0).abs_top(0).abs_right(0).abs_bottom(0);
    // The outline of the area, as wide as nothing until the keyboard is in it.
    let empty = empty.border(0, 0xffffff).border_top(0, 0xffffff);
    let area = column([list.clone(), rail, card.clone(), empty]).flex(1).stretch();
    let root = column([area]).background(0x101010);
    layout::layout_root(&root, 400, 300, 0);
    let Element::Container(c) = &list else { unreachable!() };
    let r = list.rect();
    assert_eq!(scroll_layer(&root, c, r), Some(false));
    let Some(ScrollPlan::Flat { copy, fixed, .. }) = scroll_plan(&root, c, r, -20) else {
        panic!("what is painted over a scroll container must not have all of it drawn again");
    };
    assert_eq!(copy, r);
    // The rail is as large as its two ticks, and a layer that draws nothing is not there.
    assert_eq!(fixed.len(), 2);
    assert!(fixed.contains(&Rect { x: 4, y: 16, w: 12, h: 100 }));
    assert!(fixed.contains(&card.rect()));

    // The card stays where it is, and its picture went 20 px up with the rest.
    let Rect { x, y, w, h } = card.rect();
    let again = fixed_damage(&[card.rect()], copy, -20).rects;
    assert_eq!(again, [Rect { x, y: 0, w, h: y + h }]);
    // Out of the pixels that moved, only where it is.
    let beside = Rect { w: x, ..copy };
    let again = fixed_damage(&[card.rect()], beside, -20).rects;
    assert_eq!(again, [card.rect()]);
}

#[test]
fn a_scroll_asks_only_what_was_given_a_backdrop_blur() {
    let open = signal(true);
    let list = column([column([]).height(2000)]).flex(1).stretch().scrollable(signal(0));
    let glass = column([]).height(40).abs_left(0).abs_top(0).abs_right(0).backdrop_blur(8);
    let layer = column([glass.clone()]).abs_left(0).abs_top(0).abs_right(0).abs_bottom(0)
        .visible(move || open.get());
    let cut = column([]).height(40).abs_left(0).abs_top(-100).abs_right(0).backdrop_blur(8);
    let below = column([cut.clone()]).height(60).overflow_hidden();
    let area = column([list.clone(), layer.clone()]).flex(1).stretch();
    let root = column([area.clone(), below]).background(0x101010);
    mounted(&root);
    layout::layout_root(&root, 400, 300, 0);
    let Element::Container(c) = &list else { unreachable!() };
    let r = list.rect();
    assert!(!scroll_backdrop_safe(&root, r, c, &[]), "the glass over the list samples what moves");
    assert!(scroll_backdrop_safe(&root, r, c, &[glass.rect()]), "and is drawn again whole");
    assert!(!scroll_backdrop_safe(&root, r, c, &[Rect { w: 399, ..glass.rect() }]), "a part of it is not enough");
    assert!(scroll_region(&root, c, r, -40).is_some(), "the picture moves under the glass");

    open.set(false);
    pass(&root, false);
    // What is left lies over the list, and the box that holds it cuts it away there.
    assert!(intersects(cut.rect(), r));
    assert!(scroll_backdrop_safe(&root, r, c, &[]), "one that is not shown samples nothing");
    open.set(true);
    pass(&root, false);
    assert!(!scroll_backdrop_safe(&root, r, c, &[]));

    // One that left the tree is still alive here, and still names the holder it had.
    let Element::Container(holder) = &area else { unreachable!() };
    holder.children.borrow_mut().pop();
    assert!(!holds(&area, &layer));
    assert!(scroll_backdrop_safe(&root, r, c, &[]), "one that left the tree samples nothing");
}

#[test]
fn a_scroll_with_too_much_painted_over_it_draws_the_view_again() {
    let moves = |over: Vec<Element>| {
        let list = column([column([]).height(2000)]).flex(1).stretch().scrollable(signal(0));
        let root = column(std::iter::once(list.clone()).chain(over)).background(0x101010);
        layout::layout_root(&root, 400, 300, 0);
        let Element::Container(c) = &list else { unreachable!() };
        scroll_plan(&root, c, list.rect(), -20).is_some()
    };
    let layer = |w: i32, h: i32, x: i32| column([]).width(w).height(h).abs_left(x).abs_top(0).background(0x202020);
    assert!(moves(vec![layer(400, 100, 0)]));
    assert!(!moves(vec![layer(400, 200, 0)]), "over more than half of the view");
    assert!(moves((0..FIXED_LIMIT as i32).map(|i| layer(4, 4, 10 * i)).collect()));
    assert!(!moves((0..=FIXED_LIMIT as i32).map(|i| layer(4, 4, 10 * i)).collect()));
}

#[test]
fn what_shows_through_a_scroll_container_stays_put_under_it() {
    let under = column([]).width(50).height(40).abs_left(20).abs_top(30).background(0x303030);
    let list = column([column([]).height(2000)]).abs_left(0).abs_top(0).abs_right(0).abs_bottom(0)
        .scrollable(signal(0));
    let root = column([under.clone(), list.clone()]).background(0x101010);
    layout::layout_root(&root, 400, 300, 0);
    let Element::Container(c) = &list else { unreachable!() };
    let c = c.clone();
    let fixed = |list: &Element| match scroll_plan(&root, &c, list.rect(), -20) {
        Some(ScrollPlan::Flat { fixed, .. }) => fixed,
        _ => panic!("a flat plan"),
    };
    let seen = fixed(&list);
    assert_eq!(seen, [under.rect()]);
    let list = list.background(0x101010);
    assert!(fixed(&list).is_empty(), "an opaque scroll container hides what is under it");
}

/// Boxes within boxes, some absolute, raised, clipping, hidden, see-through, shadowed or moved.
fn any_tree(next: &mut impl FnMut(u64) -> u64, depth: u32) -> Element {
    let kids: Vec<Element> = if depth == 0 { Vec::new() } else { (0..next(5)).map(|_| any_tree(next, depth - 1)).collect() };
    let el = if next(3) == 0 { crate::row(kids) } else { column(kids) };
    let mut el = el.width(20 + next(180) as i32).height(10 + next(120) as i32);
    if next(4) == 0 { el = el.abs_left(next(200) as i32 - 60).abs_top(next(200) as i32 - 60); }
    if next(5) == 0 { el = el.z_index(next(3) as i32 - 1); }
    if next(5) == 0 { el = el.overflow_hidden(); }
    if next(3) == 0 { el = el.background(0x202020); }
    if next(9) == 0 { el = el.background_alpha(0.5); }
    if next(8) == 0 { el = el.box_shadow(crate::Shadow { color: 0, alpha: 0.5, blur: 6, x: 0, y: 12, spread: 0, inset: false }); }
    if next(12) == 0 { el = el.transform(crate::Transform::translate(30.0, -10.0)); }
    match next(8) {
        0 => el.visible(|| true),
        1 => el.visible(|| false),
        2 => crate::element::reactive(move || el.clone()),
        _ => el,
    }
}

fn numbers(mut state: u64) -> impl FnMut(u64) -> u64 {
    move |n| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % n
    }
}

fn all_of(el: &Element, out: &mut Vec<Element>) {
    out.push(el.clone());
    match el {
        Element::Show(n) => all_of(&n.inner, out),
        Element::Reactive(n) => all_of(&n.inner.borrow(), out),
        Element::Container(c) => c.children.borrow().iter().for_each(|child| all_of(child, out)),
        Element::Leaf(_) => {}
    }
}

fn any_window(seed: u64) -> (Element, Vec<Element>, Vec<Rect>) {
    let mut next = numbers(seed);
    let kids: Vec<Element> = (0..4).map(|_| any_tree(&mut next, 4)).collect();
    let root = column(kids).width(400).height(400).background(0x101010);
    mounted(&root);
    layout::layout_root(&root, 400, 400, 0);
    let mut all = Vec::new();
    all_of(&root, &mut all);
    let places = (0..24).map(|_| Rect {
        x: next(400) as i32, y: next(400) as i32, w: 1 + next(60) as i32, h: 1 + next(40) as i32,
    }).collect();
    (root, all, places)
}

#[test]
fn what_paints_in_a_place_is_told_as_its_bounds_tell_it() {
    let (mut inside, mut outside) = (0, 0);
    for seed in 1..60 {
        let (_root, all, places) = any_window(seed * 7919);
        for el in &all {
            for &r in &places {
                let told = inks_in(el, r);
                assert_eq!(told, intersects(union_rect(el), r), "seed {seed}: {:?} in {r:?}", el.rect());
                if told { inside += 1 } else { outside += 1 }
            }
        }
    }
    assert!(inside > 1000 && outside > 1000, "{inside} in, {outside} out");
}

// The three searches below as they were when each sorted and walked everything it met.
fn painted_over(el: &Element, region: Rect) -> Vec<Element> {
    let mut later = Vec::new();
    let mut node = el.clone();
    while let Some(holder) = node.link().parent() {
        if let Element::Container(c) = &holder {
            let clips = c.clips() && !c.rect.get().covers(region);
            let mut after = false;
            for child in stacked(c, &c.children.borrow()) {
                if after && !clips { later.push(child.clone()); }
                after |= child.same(&node);
            }
        }
        node = holder;
    }
    later
}

fn opaque_before_target(el: &Element, target: &Rc<ContainerNode>, region: Rect) -> Option<bool> {
    match el {
        Element::Show(n) => opaque_before_target(&n.inner, target, region),
        Element::Reactive(n) => opaque_before_target(&n.inner.borrow(), target, region),
        Element::Container(c) if Rc::ptr_eq(c, target) => Some(false),
        Element::Container(c) => {
            let found = c.children.borrow().iter().find_map(|child| opaque_before_target(child, target, region))?;
            let opaque = c.bg_alpha.get() == 1.0 && c.bg.get().is_some() && c.opacity.get() == 1.0
                && c.rect.get().covers(region);
            Some(found || opaque)
        }
        _ => None,
    }
}

fn first_opaque_cover(el: &Element, region: Rect, clip: Rect, allow_self: bool) -> Option<Element> {
    if el.hidden() || !inks_in(el, region) { return None; }
    match el {
        Element::Show(n) => return first_opaque_cover(&n.inner, region, clip, allow_self),
        Element::Reactive(n) => return first_opaque_cover(&n.inner.borrow(), region, clip, allow_self),
        _ => {}
    }
    let Element::Container(c) = el else { return None };
    if !c.transform.get().is_identity() { return None; }
    let style = resolved_style(&c.box_, false);
    let inner = box_covers_interior(&c.box_, c.rect.get(), &style, region, clip)?;
    let clip = if c.clips() { inner } else { clip };
    let children = c.children.borrow();
    let ordered: Vec<_> = stacked(c, &children).collect();
    for (index, child) in ordered.iter().enumerate() {
        if let Some(found) = first_opaque_cover(child, region, clip, true) {
            if !ordered[index + 1..].iter().any(|later| scroll_paints(later, region)) { return Some(found); }
        }
    }
    (allow_self && style.bg_alpha == 1.0 && style.bg.is_some()).then(|| el.clone())
}

#[test]
fn what_covers_a_place_is_found_as_a_search_of_everything_finds_it() {
    let window = Rect { x: 0, y: 0, w: 400, h: 400 };
    let ids = |list: &[Element]| { let mut ids: Vec<_> = list.iter().map(id_of).collect(); ids.sort(); ids };
    let (mut over, mut clear, mut covers) = (0, 0, 0);
    for seed in 1..200 {
        let (root, all, places) = any_window(seed * 104729);
        for r in places.iter().flat_map(|&r| [r, Rect { w: 3, h: 3, ..r }]) {
            let found = find_opaque_cover(&root, r, window, 0, DEFAULT_FG, false, false).map(|found| id_of(&found.0));
            assert_eq!(found, first_opaque_cover(&root, r, window, false).map(|el| id_of(&el)), "seed {seed}: cover of {r:?}");
            covers += found.is_some() as usize;
        }
        // Every box against every box: a few windows are plenty.
        if seed > 40 { continue; }
        for el in &all {
            for &r in &places[..4] {
                let mut later = Vec::new();
                any_painted_over(el, r, |el| { later.push(el.clone()); false });
                let all_later = painted_over(el, r);
                assert_eq!(ids(&later), ids(&all_later), "seed {seed}: over {:?} in {r:?}", el.rect());
                over += later.len();
                for target in &all {
                    let Element::Container(c) = target else { continue };
                    let walked = opaque_before_target(el, c, r)
                        .or_else(|| all_later.iter().find_map(|later| opaque_before_target(later, c, r)))
                        .unwrap_or(false);
                    assert_eq!(scrolls_clear_of(el, c, r), walked, "seed {seed}: {:?} under {:?}", target.rect(), el.rect());
                    clear += walked as usize;
                }
            }
        }
    }
    assert!(over > 1000 && clear > 100 && covers > 100, "{over} over, {clear} clear, {covers} covers");
}

#[test]
fn only_a_key_given_to_something_alive_is_looked_for() {
    let field = crate::input("names-field", signal(String::new()), "");
    let named = column([]).height(10).focusable("names-box");
    let root = column([field, named.clone()]).width(100);
    mounted(&root);
    assert!(names_focusable("names-box") && !names_focusable("names-field"), "an input has its key of its own");
    assert!(focusable_element(&root, "names-box").is_some_and(|el| el.same(&named)));
    assert!(focusable_element(&root, "names-field").is_none());
    let renamed = named.focusable("names-other");
    assert!(!names_focusable("names-box") && names_focusable("names-other"));
    drop((root, renamed));
    assert!(!names_focusable("names-other"));
}

#[test]
fn children_that_paint_out_of_list_order_are_sorted_once() {
    let kids: Vec<Element> = (0..10).map(|i| {
        let el = column([]).height(10);
        match i { 2 => el.abs_left(0).abs_top(0), 5 => el.z_index(-1), _ => el }
    }).collect();
    let tree = column(kids.clone()).width(100);
    let Element::Container(c) = &tree else { unreachable!() };
    mounted(&tree);
    layout::layout_root(&tree, 100, 100, 0);
    let expected = [5, 0, 1, 3, 4, 6, 7, 8, 9, 2].map(|i| id_of(&kids[i]));
    assert_eq!(order(c), expected);
    let kept = c.order.borrow().clone().expect("kept after the first look");
    assert_eq!(order(c), expected);
    assert!(Rc::ptr_eq(&kept, c.order.borrow().as_ref().unwrap()), "and not made again");
    let children = c.children.borrow();
    let run = |run: std::ops::Range<usize>| stacked_run(c, &children, run).map(id_of).collect::<Vec<_>>();
    assert_eq!(run(1..6), [5, 1, 3, 4, 2].map(|i| id_of(&kids[i])));
    let mut back: Vec<_> = stacked_run(c, &children, 1..6).rev().map(id_of).collect();
    back.reverse();
    assert_eq!(back, run(1..6));

    // One of them comes to stand elsewhere: the holder looks again.
    let _raised = kids[0].clone().z_index(7);
    assert!(c.order.borrow().is_none());
    assert_eq!(order(c).last(), Some(&id_of(&kids[0])));

    // Of a long list only the rows asked for are sorted.
    let rows: Vec<Element> = (0..200).map(|i| if i % 50 == 3 { column([]).height(10).z_index(1) } else { column([]).height(10) }).collect();
    let list = column(rows.clone()).width(100);
    let Element::Container(c) = &list else { unreachable!() };
    mounted(&list);
    layout::layout_root(&list, 100, 100, 0);
    let children = c.children.borrow();
    let seen: Vec<_> = stacked_run(c, &children, 52..56).map(id_of).collect();
    assert_eq!(seen, [52, 54, 55, 53].map(|i| id_of(&rows[i])));
    assert!(c.order.borrow().is_none());
}

fn order(c: &ContainerNode) -> Vec<usize> {
    let children = c.children.borrow();
    stacked(c, &children).map(id_of).collect()
}

#[test]
fn a_container_learns_at_layout_how_its_children_stack_and_forgets_when_one_moves() {
    let (a, b, raised) = (column([]).height(10), column([]).height(10), signal(0));
    let plain = column([a.clone(), b.clone()]).width(100);
    let Element::Container(c) = &plain else { unreachable!() };
    assert!(c.may_hold_abs() && !c.in_order(), "nothing is known before a layout");
    mounted(&plain);
    layout::layout_root(&plain, 100, 100, 0);
    assert!(!c.may_hold_abs() && c.in_order());
    assert_eq!(order(c), [id_of(&a), id_of(&b)]);

    // Raising the first child above the second is not a layout change: the holder is told.
    let a = a.z_index(move || raised.get());
    raised.set(3);
    pass(&plain, false);
    assert!(!c.in_order(), "a raised child forgets the order");
    assert_eq!(order(c), [id_of(&b), id_of(&a)]);
    layout::layout_root(&plain, 100, 100, 0);
    assert!(!c.in_order() && !c.may_hold_abs(), "looked at again: out of order, still no absolute child");
    assert_eq!(order(c), [id_of(&b), id_of(&a)]);

    // A child that becomes absolute is seen by what asks for the painted bounds.
    let b = b.abs_left(150).abs_top(0).width(20);
    assert!(c.may_hold_abs(), "the holder was told before any layout ran");
    c.layout_key.set(None);
    layout::layout_root(&plain, 100, 100, 0);
    assert!(c.may_hold_abs());
    assert_eq!(union_rect(&plain).w, 170, "the absolute child hangs out to the right");
    drop(b);
}

#[test]
fn a_swapped_reactive_child_and_a_new_row_make_the_holder_look_again() {
    let floating = signal(false);
    let swap = crate::element::reactive(move || {
        if floating.get() { column([]).width(20).height(10).abs_left(150).abs_top(0) } else { column([]).height(10) }
    });
    let tree = column([swap, column([]).height(10)]).width(100);
    let Element::Container(c) = &tree else { unreachable!() };
    mounted(&tree);
    layout::layout_root(&tree, 100, 100, 0);
    assert!(!c.may_hold_abs() && c.in_order());
    floating.set(true);
    pass(&tree, false);
    assert!(c.may_hold_abs() && !c.in_order(), "the swap told the holder");
    layout::layout_root(&tree, 100, 100, 0);
    assert!(c.may_hold_abs());
    assert_eq!(union_rect(&tree).w, 170);

    let items = signal(vec![1u32, 2]);
    let list = column([]).each(move || items.get(), |item| *item, |item| {
        if *item == 3 { column([]).height(10).z_index(-1) } else { column([]).height(10) }
    });
    mounted(&list);
    layout::layout_root(&list, 100, 100, 0);
    let rows = flow_column(&list).unwrap();
    assert!(rows.in_order());
    items.set(vec![1, 2, 3]);
    pass(&list, false);
    assert!(!rows.in_order(), "a changed child list is unknown until the next layout");
    layout::layout_root(&list, 100, 100, 0);
    let lowered = rows.children.borrow()[2].clone();
    assert_eq!(order(&rows)[0], id_of(&lowered), "the lowered row paints first");
}

/// Every rect of what `el` shows, in tree order.
fn shown_rects(el: &Element, out: &mut Vec<(i32, i32, i32, i32)>) {
    if el.hidden() { return; }
    let r = el.rect();
    out.push((r.x, r.y, r.w, r.h));
    match el {
        Element::Container(c) => for child in c.children.borrow().iter() { shown_rects(child, out); },
        Element::Show(n) => shown_rects(&n.inner, out),
        Element::Reactive(n) => shown_rects(&n.inner.borrow(), out),
        Element::Leaf(_) => {}
    }
}

/// Nothing of the last layout is kept anywhere under `el`: the next one is done whole.
fn forget_layouts(el: &Element) {
    match el {
        Element::Container(c) => {
            c.forget_layout();
            c.forget_children();
            c.clear_child_index();
            for child in c.children.borrow().iter() { forget_layouts(child); }
        }
        Element::Show(n) => forget_layouts(&n.inner),
        Element::Reactive(n) => forget_layouts(&n.inner.borrow()),
        Element::Leaf(_) => {}
    }
}

/// The children of every long column under `el` that `child_range` finds for `clip`,
/// checked against asking each child.
fn indexed_ranges(el: &Element, clip: Rect, out: &mut Vec<std::ops::Range<usize>>) {
    if el.hidden() { return; }
    match el {
        Element::Container(c) => {
            let children = c.children.borrow();
            if c.vertical && children.len() >= INDEXED_CHILDREN {
                let range = child_range(c, &children, clip);
                for (i, child) in children.iter().enumerate() {
                    if !child.hidden() && intersects(union_rect(child), clip) {
                        assert!(range.contains(&i), "child {i} is in view and not in {range:?}");
                    }
                }
                out.push(range);
            }
            for child in children.iter() { indexed_ranges(child, clip, out); }
        }
        Element::Show(n) => indexed_ranges(&n.inner, clip, out),
        Element::Reactive(n) => indexed_ranges(&n.inner.borrow(), clip, out),
        Element::Leaf(_) => {}
    }
}

/// What a chat screen is made of: a header, a scrolling area that centers a long list of
/// rows and a footer under it, a composer. Row `i` is as tall as `heights[i]` says and
/// there while `shown[i]`; `items` are the rows of a second, keyed list.
fn screen(
    heights: &[crate::Signal<i32>],
    shown: &[crate::Signal<bool>],
    items: crate::Signal<Vec<u32>>,
    scroll: crate::Signal<i32>,
    gap: crate::Signal<i32>,
) -> Element {
    let rows: Vec<Element> = heights.iter().zip(shown).enumerate().map(|(i, (&h, &s))| {
        let body = canvas(30 + (i as i32 % 5) * 7, 10, |_| {}).height(move || h.get());
        let row = match i % 6 {
            0 => body,
            1 => column([body, canvas(10, 4, |_| {})]).gap(2).padding_y(1),
            2 => row([canvas(8, 8, |_| {}), column([body])]).items_center().gap(3),
            3 => column([body]).margin_top(2).margin_bottom(3).max_width(50),
            4 => column([row([body, canvas(6, 6, |_| {}).stretch()]).gap(1)]).items_end(),
            _ => column([canvas(9, 3, |_| {}).abs_top(-2).abs_left(1), body]).padding_x(2),
        };
        if i % 3 == 0 { row.visible(move || s.get()) } else { row.shown(move || s.get()) }
    }).collect();
    let list = column(rows).gap(move || gap.get()).items_center().max_width(90).margin_top(5).margin_bottom(4);
    let all = heights.to_vec();
    let keyed = column([]).each(
        move || items.get(),
        |item| *item,
        move |item| {
            let h = all[*item as usize % all.len()];
            column([canvas(20, 5, |_| {}).height(move || h.get() / 2 + 1)]).padding_y(1)
        },
    );
    let area = column([list, keyed, canvas(40, 6, |_| {})])
        .items_center()
        .padding_x(4)
        .flex(1)
        .scrollable(scroll)
        .stick_to_bottom(20);
    column([canvas(100, 12, |_| {}), area, canvas(100, 9, |_| {})]).gap(1)
}

#[test]
fn a_layout_patched_child_by_child_is_the_layout_done_whole() {
    let mut random = lcg(0x2545_F491);
    let heights: Vec<_> = (0..70).map(|i| signal(8 + i % 9)).collect();
    let shown: Vec<_> = (0..70).map(|i| signal(i % 11 != 0)).collect();
    let (items, scroll, gap) = (signal(vec![1u32, 2, 3]), signal(0), signal(2));
    // Two of the same screen on the same signals: one keeps what its layouts know, the
    // other is laid out whole every time.
    let patched = screen(&heights, &shown, items, scroll, gap);
    let whole = screen(&heights, &shown, items, scroll, gap);
    mounted(&patched);
    mounted(&whole);
    let rects = |tree: &Element| { let mut out = Vec::new(); shown_rects(tree, &mut out); out };
    let clips = [Rect { x: 0, y: 0, w: 130, h: 100 }, Rect { x: 0, y: 40, w: 130, h: 30 }, Rect { x: 0, y: -500, w: 130, h: 2000 }];
    for step in 0..500 {
        for _ in 0..1 + random(3) {
            match random(20) {
                0 => scroll.set(random(400) as i32),
                1 => scroll.set(-1),
                2 => gap.set(random(4) as i32),
                3 => items.set((0..random(6)).map(|i| i * 3 + random(3)).collect()),
                4 | 5 => shown[random(70) as usize].update(|on| *on = !*on),
                // The last rows are the ones a reply being written changes.
                6..=11 => heights[69 - random(3) as usize].set(4 + random(60) as i32),
                _ => heights[random(70) as usize].set(4 + random(30) as i32),
            }
        }
        let (w, h) = if step % 97 == 96 { (110, 90) } else { (130, 100) };
        pass(&patched, false);
        layout::layout_root(&patched, w, h, 0);
        pass(&whole, false);
        forget_layouts(&whole);
        layout::layout_root(&whole, w, h, 0);
        assert_eq!(rects(&patched), rects(&whole), "step {step}");
        for clip in clips {
            let (mut kept, mut fresh) = (Vec::new(), Vec::new());
            indexed_ranges(&patched, clip, &mut kept);
            indexed_ranges(&whole, clip, &mut fresh);
            assert_eq!(kept, fresh, "step {step}, rows in {clip:?}");
        }
    }
}

#[test]
fn one_row_of_a_long_list_changing_lays_out_that_row() {
    let heights: Vec<_> = (0..400).map(|_| signal(10)).collect();
    let rows: Vec<Element> = heights.iter().map(|&h| {
        column([canvas(30, 10, |_| {}).height(move || h.get()), canvas(10, 2, |_| {})])
    }).collect();
    let footer = canvas(20, 5, |_| {});
    let list = column(rows).items_center().max_width(80);
    let tree = column([column([list.clone(), footer.clone()]).items_center().flex(1).scrollable(signal(0))]);
    mounted(&tree);
    layout::layout_root(&tree, 200, 100, 0);
    let cost = || layout::COST.with(|cost| cost.replace((0, 0)));
    let Element::Container(c) = &list else { unreachable!() };
    let clip = Rect { x: 0, y: 0, w: 200, h: 100 };
    child_range(c, &c.children.borrow(), clip);
    cost();

    // The last row grows, as a reply being written does: its two leaves are laid out
    // (measured, then placed), the one under the part that grew moves down, and so does
    // the footer under the list. Nothing else is touched.
    heights[399].set(25);
    pass(&tree, false);
    layout::layout_root(&tree, 200, 100, 0);
    let (moved, leaves) = cost();
    assert!(leaves <= 4, "{leaves} leaves laid out");
    assert_eq!(moved, 2, "nodes moved");
    assert_eq!(footer.rect().y, 399 * 12 + 27);
    assert_eq!(c.cold_mut().child_y.borrow().as_ref().map(|index| index.edges.len()), Some(399), "the rows above keep their place in the index");

    // The same height again: no layout at all.
    heights[399].set(25);
    pass(&tree, false);
    layout::layout_root(&tree, 200, 100, 0);
    assert_eq!(cost(), (0, 0));

    // A row in the middle: the rows under it move, each as one subtree, and none is laid out.
    heights[200].set(11);
    pass(&tree, false);
    layout::layout_root(&tree, 200, 100, 0);
    let (moved, leaves) = cost();
    assert!(leaves <= 4, "{leaves} leaves laid out");
    assert_eq!(moved, 1 + 199 * 3 + 1, "the rest of the row, the 199 rows below, the footer");
    assert_eq!(footer.rect().y, 399 * 12 + 27 + 1);
}

#[test]
fn a_row_coming_into_or_leaving_a_long_keyed_list_lays_out_that_row_alone() {
    let items = signal((0..400u32).collect::<Vec<_>>());
    let list = column([]).each(move || items.get(), |item: &u32| *item, |_: &u32| column([canvas(30, 10, |_| {})]));
    let footer = canvas(20, 5, |_| {});
    let tree = column([column([list.clone(), footer.clone()]).flex(1).scrollable(signal(0))]);
    mounted(&tree);
    let _win = TestWindow::new(200, 100);
    layout::layout_root(&tree, 200, 100, 0);
    let cost = || layout::COST.with(|cost| cost.replace((0, 0)));
    let tops = || {
        let Some(c) = flow_column(&list) else { unreachable!() };
        let tops: Vec<i32> = c.children.borrow().iter().map(|row| row.rect().y).collect();
        tops
    };
    let stacked = |rows: i32| (0..rows).map(|i| i * 10).collect::<Vec<_>>();
    let in_view = |dmg: &damage::Damage| {
        dmg.rects.iter().filter(|r| intersects(**r, Rect { x: 0, y: 0, w: 200, h: 100 })).map(|r| (r.x, r.y, r.w, r.h)).collect::<Vec<_>>()
    };
    cost();

    // A row at the end, under the window: that row is laid out, the footer moves, and
    // nothing in view is repainted.
    items.update(|items| items.push(400));
    let (dmg, expected) = damaged_frame(&tree, 200, 100);
    assert!(unrepainted(&expected, &dmg.rects).is_empty());
    assert_eq!(in_view(&dmg), vec![]);
    let (moved, leaves) = cost();
    assert!(leaves <= 4, "{leaves} leaves laid out");
    assert!(moved <= 2, "{moved} nodes moved");
    assert_eq!(tops(), stacked(401));
    assert_eq!(footer.rect().y, 4010);

    // A row out of the middle: the rows under it move up, and none of them is laid out.
    items.update(|items| { items.remove(200); });
    let (dmg, expected) = damaged_frame(&tree, 200, 100);
    assert!(unrepainted(&expected, &dmg.rects).is_empty());
    assert_eq!(in_view(&dmg), vec![]);
    let (_, leaves) = cost();
    assert!(leaves <= 4, "{leaves} leaves laid out");
    assert_eq!(tops(), stacked(400));
    assert_eq!(footer.rect().y, 4000);

    // The last row out: the footer moves up under the row before it.
    items.update(|items| { items.pop(); });
    damaged_frame(&tree, 200, 100);
    assert_eq!(tops(), stacked(399));
    assert_eq!(footer.rect().y, 3990);

    // Two rows swap places in view, and a row comes in at the top: what is in view moves
    // and is repainted, and the rows stand as a whole layout puts them.
    items.update(|items| { items.swap(1, 2); items.insert(0, 1000); });
    let (dmg, expected) = damaged_frame(&tree, 200, 100);
    assert!(unrepainted(&expected, &dmg.rects).is_empty());
    assert!(!in_view(&dmg).is_empty());
    assert_eq!(tops(), stacked(400));
    assert_eq!(footer.rect().y, 4000);
}

#[test]
fn wrapped_text_that_changes_within_its_box_is_painted_again_and_not_laid_out() {
    use crate::{text, WhiteSpace};
    let value = signal("aa bb cc".to_string());
    // Without a text engine a char is 10 px wide at size 20, and a line 20 px tall: three
    // lines of two chars in a column 45 wide.
    let para = text(move || value.get()).font_size(20).white_space(WhiteSpace::Normal);
    let under = canvas(10, 5, |_| {});
    let tree = column([column([para.clone(), under.clone()]).width(45)]);
    mounted(&tree);
    layout::layout_root(&tree, 200, 100, 0);
    let laid = para.rect();
    assert_eq!((laid.w, laid.h), (45, 60));
    let step = |s: &str| {
        value.set(s.to_string());
        let (mut dmg, mut relayout) = (damage::Damage::new(), false);
        update_node(&tree, &mut dmg, &mut relayout, &mut Vec::new(), &mut Vec::new(), false);
        layout::layout_root(&tree, 200, 100, 0);
        (relayout, !dmg.rects.is_empty())
    };
    // A word changes and the text still wraps to three lines as wide: painted, not laid out.
    assert_eq!(step("aa bb cd"), (false, true));
    assert_eq!(para.rect(), laid);
    // A fourth line: laid out, and what is under it moves.
    assert_eq!(step("aa bb cc dd"), (true, true));
    assert_eq!((para.rect().h, under.rect().y), (80, 80));
    // One line narrower than the column: the text's own width, laid out.
    assert_eq!(step("aa"), (true, true));
    assert_eq!((para.rect().w, para.rect().h), (20, 20));

    // In a row, how wide the text would be on its own sizes it among its siblings.
    let value = signal("aa bb cc".to_string());
    let para = text(move || value.get()).font_size(20).white_space(WhiteSpace::Normal);
    let tree = column([row([para.clone(), canvas(10, 5, |_| {})]).width(55)]);
    mounted(&tree);
    layout::layout_root(&tree, 200, 100, 0);
    value.set("aa bb cd".to_string());
    let mut relayout = false;
    update_node(&tree, &mut damage::Damage::new(), &mut relayout, &mut Vec::new(), &mut Vec::new(), false);
    assert!(relayout);
}

#[test]
fn wrapped_text_that_keeps_changing_wraps_as_a_new_text_of_its_value() {
    use crate::element::{TextNode, WRAP_MEASURES};
    use crate::{label, text, WhiteSpace};
    let mut lcg_u32 = lcg(0x3C6E_F372);
    let mut random = move |below: usize| lcg_u32(below.max(1) as u32) as usize;
    let measured = || WRAP_MEASURES.with(|n| n.replace(0));
    let lines = |el: &Element| el.with_leaf::<TextNode, _>(|_, n| n.wrapped()).unwrap();
    // The byte char `n` of `s` starts at, or its end.
    let at = |s: &str, n: usize| s.char_indices().map(|(i, _)| i).chain([s.len()]).nth(n).unwrap();
    // The text's own width, or its column's.
    for pinned in [false, true] {
        let (value, size, room, space) = (signal(String::new()), signal(10), signal(200), signal(WhiteSpace::Normal));
        // Without a text engine a char is half the font size wide: 40 to a line of 200 at size 10.
        let para = text(move || value.get()).font_size(move || size.get()).white_space(move || space.get());
        let holder = if pinned {
            column([para.clone().width(move || room.get())])
        } else {
            column([para.clone()]).width(move || room.get())
        };
        let tree = column([holder]);
        mounted(&tree);
        layout::layout_root(&tree, 400, 4000, 0);
        // A new text of the same value, wrapped whole where the other one is.
        let fresh = |s: &str| {
            let el = label(s).font_size(size.get_untracked()).white_space(space.get_untracked());
            let holder = if pinned {
                column([el.clone().width(room.get_untracked())])
            } else {
                column([el.clone()]).width(room.get_untracked())
            };
            layout::layout_root(&column([holder]), 400, 4000, 0);
            el
        };
        let (mut again, mut whole) = (0, 0);
        for step in 0..360 {
            let old = value.get_untracked();
            let next = if step < 240 {
                // Streamed in: a word, a char into the last word, a paragraph, a space.
                match random(10) {
                    0..=5 => format!("{old} w{step}"),
                    6 | 7 => format!("{old}x"),
                    8 => format!("{old}\nw{step}"),
                    _ => format!("{old} "),
                }
            } else {
                // Edited anywhere, while the size, the room or the wrapping changes at times
                // in the same pass.
                match random(8) {
                    0 => size.set(if size.get_untracked() == 10 { 12 } else { 10 }),
                    1 => room.set(if room.get_untracked() == 200 { 150 } else { 200 }),
                    2 => space.set(if space.get_untracked() == WhiteSpace::Normal { WhiteSpace::NoWrap } else { WhiteSpace::Normal }),
                    _ => {}
                }
                let n = old.chars().count();
                let (a, b) = (at(&old, random(n + 1)), at(&old, random(n + 1)));
                let (a, b) = (a.min(b), a.max(b));
                match random(6) {
                    0 => format!("{}w{step} {}", &old[..a], &old[a..]),
                    1 => format!("{}{}", &old[..a], &old[b..]),
                    2 => format!("{}y z{}", &old[..a], &old[b..]),
                    3 => old[..a].to_string(),
                    4 => format!("w{step} {old}"),
                    _ => format!("{old} w{step}"),
                }
            };
            let long = lines(&para).len() >= 12;
            measured();
            value.set(next.clone());
            pass(&tree, false);
            layout::layout_root(&tree, 400, 4000, 0);
            let used = measured();
            let new = fresh(&next);
            let all = measured();
            assert_eq!((para.rect().w, para.rect().h), (new.rect().w, new.rect().h), "step {step}: {next:?}");
            if space.get_untracked() == WhiteSpace::Normal {
                assert_eq!(lines(&para), lines(&new), "step {step}: {next:?}");
            }
            if step < 240 {
                // The lines before the last one or two are kept, not measured again.
                assert!(!long || used * 3 < all, "step {step}: {used} measures to wrap again, {all} to wrap whole");
                (again, whole) = (again + used, whole + all);
            }
        }
        assert!(again * 3 < whole, "{again} measures to wrap the stream again, {whole} to wrap it whole");
    }
}

#[test]
fn a_centered_child_that_keeps_its_size_is_not_moved_by_a_relayout() {
    let (h, pad) = (signal(10), signal(0));
    let body = canvas(30, 10, |_| {}).height(move || h.get());
    let card = column([body.clone(), row([canvas(5, 5, |_| {}), canvas(7, 9, |_| {})]).items_center().gap(2)]).max_width(60);
    let side = row([canvas(4, 4, |_| {}), canvas(3, 20, |_| {})]).items_end();
    let tree = column([card.clone(), side.clone()]).items_center().padding_y(move || pad.get());
    mounted(&tree);
    layout::layout_root(&tree, 200, 100, 0);
    assert_eq!((card.rect().x, body.rect().x), (70, 70));
    let cost = || layout::COST.with(|cost| cost.replace((0, 0)));
    cost();
    // Same sizes, laid out again from the top: each child goes straight to its place.
    let Element::Container(c) = &tree else { unreachable!() };
    c.forget_layout();
    layout::layout_root(&tree, 200, 100, 0);
    assert_eq!(cost().0, 0, "nothing moved");
    // A child grows: what is under it moves down once, and nothing moves sideways.
    h.set(14);
    pass(&tree, false);
    layout::layout_root(&tree, 200, 100, 0);
    assert_eq!(cost().0, 6, "the row under what grew and the row under the card, two leaves each");
    assert_eq!((card.rect().x, side.rect().y), (70, 14 + 9));
}

thread_local! {
    /// The slides of the last `damaged_frame`: how far each moved the picture, the
    /// pixels that came from the move, and what all of them left to draw again.
    static SLID: RefCell<(Vec<(i32, Rect)>, Vec<Rect>)> = const { RefCell::new((Vec::new(), Vec::new())) };
}

/// A frame of `tree` as `update_frame` runs one, in a window of `w` by `h` that is not
/// there: what the frame repaints, and what listing all the window shows before and
/// after its layout finds changed, which is how the damage of a layout used to be found.
fn damaged_frame(tree: &Element, w: i32, h: i32) -> (damage::Damage, Vec<Rect>) {
    TEST_WINDOW.set((w, h));
    let mut dmg = damage::Damage::new();
    let (mut relayout, mut visibility, mut repaint) = (false, Vec::new(), Vec::new());
    let anchors = capture_known_scrolls(tree);
    update_node(tree, &mut dmg, &mut relayout, &mut visibility, &mut repaint, false);
    // What the pass itself repaints is found the same way as ever.
    let mut expected = dmg.rects.clone();
    let mut slides = Slides::default();
    if relayout {
        let hidden: Vec<usize> = visibility.iter().filter(|change| change.was_visible && !change.is_visible).map(|change| id_of(&change.el)).collect();
        let (mut before, mut after) = (IdMap::default(), IdMap::default());
        collect_layout_state(tree, window_rect(), 0, &mut before, &hidden);
        layout_noting(tree, w, h, 0, anchors, &mut dmg, Some(&mut slides));
        repaint_asked(tree, &mut dmg, &visibility, &repaint);
        collect_layout_state(tree, window_rect(), 0, &mut after, &[]);
        expected.extend(layout_diff(&before, &after, &visibility, &repaint, &slides.made));
    }
    let mut late = damage::Damage::new();
    take_late_damage(&mut late);
    for r in late.rects {
        slides.carry(r, &mut dmg);
        dmg.add(r);
    }
    // What the slides left is painted rect by rect after the damage: listed, not merged.
    dmg.rects.extend(&slides.repairs);
    SLID.set((slides.made.iter().map(|slide| (slide.dy, slide.copied)).collect(), slides.repairs));
    (dmg, expected)
}

fn bounds(dmg: &damage::Damage) -> Option<Rect> {
    dmg.rects.iter().copied().reduce(|a, b| {
        let (x, y) = (a.x.min(b.x), a.y.min(b.y));
        Rect { x, y, w: (a.x + a.w).max(b.x + b.w) - x, h: (a.y + a.h).max(b.y + b.h) - y }
    })
}

#[test]
fn the_damage_a_layout_notes_as_it_goes_covers_what_comparing_the_window_finds() {
    let mut random = lcg(0x9E37_79B9);
    let heights: Vec<_> = (0..70).map(|i| signal(8 + i % 9)).collect();
    let shown: Vec<_> = (0..70).map(|i| signal(i % 11 != 0)).collect();
    let (items, scroll, gap) = (signal(vec![1u32, 2, 3]), signal(0), signal(2));
    let tree = screen(&heights, &shown, items, scroll, gap);
    mounted(&tree);
    let _win = TestWindow::new(130, 100);
    layout::layout_root(&tree, 130, 100, 0);
    WIDGET_DAMAGE.with(|damage| damage.borrow_mut().rects.clear());
    let (mut frames, mut slid, mut noted_area, mut compared_area) = (0, 0, 0i64, 0i64);
    for step in 0..1500 {
        for _ in 0..1 + random(3) {
            match random(20) {
                0 => scroll.set(random(400) as i32),
                1 => scroll.set(-1),
                2 => gap.set(random(4) as i32),
                3 => items.set((0..random(6)).map(|i| i * 3 + random(3)).collect()),
                4 | 5 => shown[random(70) as usize].update(|on| *on = !*on),
                6..=11 => heights[69 - random(3) as usize].set(4 + random(60) as i32),
                _ => heights[random(70) as usize].set(4 + random(30) as i32),
            }
        }
        let (dmg, expected) = damaged_frame(&tree, 130, 100);
        let area = |rects: &[Rect]| rects.iter().map(|r| r.w.max(0) as i64 * r.h.max(0) as i64).sum::<i64>();
        let mut compared = damage::Damage::new();
        for r in &expected { add_rect(&mut compared, *r); }
        if !expected.is_empty() { frames += 1; }
        if SLID.with(|slid| !slid.borrow().0.is_empty()) { slid += 1; }
        noted_area += area(&dmg.rects);
        compared_area += area(&compared.rects);
        let missed = unrepainted(&expected, &dmg.rects);
        assert!(missed.is_empty(), "step {step}: {:?} changed and is not in {:?}", missed.iter().map(|r| (r.x, r.y, r.w, r.h)).collect::<Vec<_>>(), dmg.rects.iter().map(|r| (r.x, r.y, r.w, r.h)).collect::<Vec<_>>());
        assert!(TOUCHES.with(|touches| touches.borrow().is_empty()), "step {step}: every note was read");
    }
    assert!(frames > 1200, "{frames} frames repainted something");
    assert!(slid > 40, "{slid} frames moved a picture");
    // Noting is not a way to repaint more: a scroll the layout makes repaints what it
    // carried, not all its container shows.
    assert!(noted_area * 100 <= compared_area * 105, "{noted_area} px noted, {compared_area} px found by comparing");
}

#[test]
fn a_layout_notes_the_nodes_it_changes_in_the_window_and_no_others() {
    let heights: Vec<_> = (0..400).map(|_| signal(10)).collect();
    let rows: Vec<Element> = heights.iter().map(|&h| {
        column([canvas(30, 10, |_| {}).height(move || h.get()), canvas(10, 2, |_| {})])
    }).collect();
    let scroll = signal(0);
    let list = column(rows).items_center().max_width(80);
    let footer = canvas(20, 5, |_| {});
    let tree = column([column([list.clone(), footer.clone()]).items_center().flex(1).scrollable(scroll)]);
    mounted(&tree);
    let _win = TestWindow::new(200, 100);
    layout::layout_root(&tree, 200, 100, 0);
    let noted = || NOTED.replace(0);
    noted();

    // Nothing changed: no layout, nothing noted, nothing repainted.
    let (dmg, _) = damaged_frame(&tree, 200, 100);
    assert_eq!((noted(), dmg.rects.len()), (0, 0));

    // Row 3 of the 8 in view grows by 6: the strip it gained and the rows under it, down
    // to the end of the window. The 396 rows under the window move and are not noted.
    heights[3].set(16);
    let (dmg, expected) = damaged_frame(&tree, 200, 100);
    assert!(unrepainted(&expected, &dmg.rects).is_empty());
    let all = bounds(&dmg).unwrap();
    assert!(all.y >= 3 * 12 - 1 && all.y + all.h <= 100, "damage from {} to {}", all.y, all.y + all.h);
    assert!(all.x >= 59 && all.x + all.w <= 141, "damage from {} to {} across", all.x, all.x + all.w);
    let count = noted();
    assert!((10..=40).contains(&count), "{count} nodes noted");

    // A row far under the window: the rows under it move, out of sight. The row and the
    // containers over it are noted, the 99 rows that moved are not, and nothing is repainted.
    heights[300].set(40);
    let (dmg, expected) = damaged_frame(&tree, 200, 100);
    assert!(unrepainted(&expected, &dmg.rects).is_empty());
    let count = noted();
    assert!(count <= 8, "{count} nodes noted");
    assert!(dmg.rects.is_empty(), "{:?}", dmg.rects.iter().map(|r| (r.x, r.y, r.w, r.h)).collect::<Vec<_>>());
}

#[test]
fn a_scroll_made_by_a_layout_repaints_what_it_carried_and_not_all_the_container_shows() {
    let heights: Vec<_> = (0..40).map(|_| signal(10)).collect();
    let rows: Vec<Element> = heights.iter().map(|&h| {
        column([canvas(30, 10, |_| {}).height(move || h.get()), canvas(10, 2, |_| {})])
    }).collect();
    let (scroll, lift) = (signal(0), signal(5));
    let scroller = column([column(rows).items_center().max_width(80)]).items_center().flex(1).scrollable(scroll).stick_to_bottom(30);
    let side = column([canvas(20, 5, |_| {}).height(move || lift.get())]).height(10);
    let tree = column([scroller.clone(), side]);
    mounted(&tree);
    let _win = TestWindow::new(200, 100);
    layout::layout_root(&tree, 200, 100, 0);
    let Element::Container(c) = &scroller else { unreachable!() };
    // The rows are a column 80 wide in the middle of a container 200 wide and 90 tall.
    // What a scroll repaints is in that column or on the scrollbar; the side is under both.
    let stray = |dmg: &damage::Damage| {
        let track = scrollbar(c).unwrap().track.inflate(1);
        let inside = |r: &Rect, of: Rect| r.x >= of.x && r.x + r.w <= of.x + of.w && r.y >= of.y && r.y + r.h <= of.y + of.h;
        dmg.rects.iter().filter(|r| r.y < 89 && !inside(r, Rect { x: 59, y: 0, w: 82, h: 90 }) && !inside(r, track)).map(|r| (r.x, r.y, r.w, r.h)).collect::<Vec<_>>()
    };
    scroll.set(390);
    damaged_frame(&tree, 200, 100);
    assert_eq!((c.scroll_max.get(), scroll_offset(c)), (390, 390));

    // The last row grows by 6 and the container follows its end: every row in view is
    // 6 px higher up. Their picture is moved there, and what is drawn again is the row
    // that grew, what came into view under it and the scrollbar.
    heights[39].set(16);
    let (dmg, expected) = damaged_frame(&tree, 200, 100);
    assert_eq!(scroll_offset(c), 396);
    assert!(unrepainted(&expected, &dmg.rects).is_empty());
    assert_eq!(SLID.with(|slid| slid.borrow().0.clone()), [(-6, Rect { x: 0, y: 0, w: 200, h: 84 })]);
    let track = scrollbar(c).unwrap().track.inflate(1);
    let before_it = dmg.rects.iter().filter(|r| r.y < 70 && r.x + r.w <= track.x).map(|r| (r.x, r.y, r.w, r.h)).collect::<Vec<_>>();
    assert_eq!(before_it, [], "the rows before the one that grew");

    // Scrolled a little way off the end, and then something outside the container is laid
    // out again. The layout does not touch the container, which goes back to its end.
    scroll.set(376);
    damaged_frame(&tree, 200, 100);
    NOTED.set(0);
    lift.set(8);
    let (dmg, expected) = damaged_frame(&tree, 200, 100);
    assert_eq!(scroll_offset(c), 396);
    assert_eq!(NOTED.get(), 2, "the side and its leaf: a box of a height of its own is laid out alone");
    assert!(unrepainted(&expected, &dmg.rects).is_empty());
    assert!(dmg.rects.iter().any(|r| r.x <= 60 && r.y <= 0 && r.x + r.w >= 140 && r.y + r.h >= 90), "the rows in view: {:?}", dmg.rects.iter().map(|r| (r.x, r.y, r.w, r.h)).collect::<Vec<_>>());
    assert_eq!(stray(&dmg), []);
}

#[test]
fn a_list_that_follows_its_end_moves_its_picture_under_what_is_painted_over_it() {
    let heights: Vec<_> = (0..40).map(|_| signal(10)).collect();
    let rows: Vec<Element> = heights.iter().map(|&h| column([]).height(move || h.get())).collect();
    let scroll = signal(0);
    let list = column(rows).flex(1).stretch().scrollable(scroll).stick_to_bottom(30);
    let card = column([]).width(40).height(20).abs_right(20).abs_top(10).background(0x202020);
    let tree = column([column([list.clone(), card.clone()]).flex(1).stretch()]).background(0x101010);
    mounted(&tree);
    let _win = TestWindow::new(200, 100);
    layout::layout_root(&tree, 200, 100, 0);
    let Element::Container(c) = &list else { unreachable!() };
    scroll.set(300);
    damaged_frame(&tree, 200, 100);
    assert_eq!((c.scroll_max.get(), scroll_offset(c)), (300, 300));

    // The last row grows by 6: the nine before it are on screen, 6 px lower down.
    heights[39].set(16);
    let (dmg, expected) = damaged_frame(&tree, 200, 100);
    assert_eq!(scroll_offset(c), 306);
    assert!(unrepainted(&expected, &dmg.rects).is_empty());
    assert_eq!(SLID.with(|slid| slid.borrow().0.clone()), [(-6, Rect { x: 0, y: 0, w: 200, h: 94 })]);
    let rects = || dmg.rects.iter().map(|r| (r.x, r.y, r.w, r.h)).collect::<Vec<_>>();
    // The card stays where it is, and its picture went up with the rows.
    let Rect { x, y, w, h } = card.rect();
    assert!(dmg.rects.contains(&Rect { x, y: y - 6, w, h: h + 6 }), "{:?}", rects());
    // Left of the card and of the scrollbar, only what came into view is drawn again.
    assert!(dmg.rects.iter().all(|r| r.x >= x || r.y >= 83), "{:?}", rects());
}

#[test]
fn a_scroll_that_holds_the_rows_in_view_in_place_moves_no_picture() {
    let heights: Vec<_> = (0..40).map(|_| signal(10)).collect();
    let rows: Vec<Element> = heights.iter().map(|&h| column([]).height(move || h.get())).collect();
    let scroll = signal(0);
    let list = column(rows).flex(1).stretch().scrollable(scroll);
    let tree = column([list.clone()]).background(0x101010);
    mounted(&tree);
    let _win = TestWindow::new(200, 100);
    layout::layout_root(&tree, 200, 100, 0);
    let Element::Container(c) = &list else { unreachable!() };
    scroll.set(200);
    damaged_frame(&tree, 200, 100);
    assert_eq!(scroll_offset(c), 200);

    // A row over the view grows by 6. The layout puts every row in view 6 px lower and
    // the container scrolls as far to keep them where they were: nothing moved on screen.
    heights[3].set(16);
    let (dmg, expected) = damaged_frame(&tree, 200, 100);
    assert_eq!(scroll_offset(c), 206);
    assert!(unrepainted(&expected, &dmg.rects).is_empty());
    assert!(SLID.with(|slid| slid.borrow().0.is_empty()));
    let track = scrollbar(c).unwrap().track.inflate(1);
    let rows = dmg.rects.iter().filter(|r| r.x < track.x).map(|r| (r.x, r.y, r.w, r.h)).collect::<Vec<_>>();
    assert_eq!(rows, []);
}

#[test]
fn a_signal_under_one_row_of_a_long_list_has_the_pass_look_at_that_row() {
    let heights: Vec<_> = (0..400).map(|_| signal(10)).collect();
    let rows: Vec<Element> = heights.iter().map(|&h| {
        column([canvas(30, 10, |_| {}).height(move || h.get()), canvas(10, 2, |_| {})])
    }).collect();
    let items = signal(vec![1u32, 2, 3]);
    let keyed = column([]).each(move || items.get(), |item| *item, |_| canvas(40, 20, |_| {}));
    let tree = column([column(rows), keyed]);
    mounted(&tree);
    layout::layout_root(&tree, 200, 100, 0);
    let looks = || LOOKS.replace(0);
    looks();

    // One row: the two columns over it look at one child each, and the row at its leaf.
    heights[250].set(12);
    pass(&tree, false);
    assert_eq!(looks(), 3);

    // Two rows far apart: the list looks at the rows from one to the other, not at all 400.
    heights[10].set(12);
    heights[30].set(12);
    pass(&tree, false);
    assert_eq!(looks(), 1 + 21 + 2);

    // Nothing marked: nothing looked at.
    pass(&tree, false);
    assert_eq!(looks(), 0);

    // The keyed list changed: its holder looks at it, and it looks at all its rows once.
    items.set(vec![3, 1, 4, 5]);
    pass(&tree, false);
    let count = looks();
    assert!(count <= 1 + 1 + 4 + 4, "{count} looks");
    heights[399].set(30);
    pass(&tree, false);
    assert_eq!(looks(), 3);
}

/// Whether `el`, a container, still has the layout it had: no change was handed to it.
fn holds_layout(el: &Element) -> bool {
    matches!(el, Element::Container(c) if c.layout_key.get().is_some() && !c.changes_pending())
}

#[test]
fn a_change_in_a_box_laid_out_alone_lays_out_nothing_above_it() {
    let laid = || layout::LAID.with(|laid| laid.replace(0));
    let alone = || layout::ALONE.with(|ids| ids.take());
    let (tall, high) = (signal(10), signal(60));
    let leaf = canvas(20, 10, |_| {}).height(move || tall.get());
    let under = canvas(20, 5, |_| {});
    // The leaf six columns down in a box of a width and a height of its own.
    let mut inner = column([leaf.clone(), under.clone()]);
    for _ in 0..5 {
        inner = column([inner, canvas(10, 3, |_| {})]).padding(1);
    }
    let boxed = column([inner]).width(80).height(move || high.get());
    // Twenty holders over it, none a boundary: a column measures what it holds, and a row
    // asks how wide it is.
    let mut holders = vec![boxed.clone()];
    for i in 0..20 {
        let held = holders[holders.len() - 1].clone();
        holders.push(if i % 2 == 0 {
            column([canvas(30, 4, |_| {}), held, canvas(30, 2, |_| {})])
        } else {
            row([held, canvas(6, 6, |_| {})]).items_center()
        });
    }
    let last = canvas(40, 8, |_| {});
    let root = column([holders[20].clone(), last.clone()]);
    let above: Vec<Element> = holders[1..].iter().cloned().chain([root.clone()]).collect();
    mounted(&root);
    layout::layout_root(&root, 300, 2000, 0);
    let places = || above.iter().map(Element::rect).collect::<Vec<_>>();
    let (placed, last_y) = (places(), last.rect().y);
    laid();
    alone();
    layout::COST.with(|cost| cost.set((0, 0)));

    // The leaf grows: the box keeps the change, and every holder keeps its layout.
    tall.set(14);
    pass(&root, false);
    assert!(above.iter().all(holds_layout), "nothing above the box was handed the change");
    assert!(!holds_layout(&boxed));
    layout::layout_root(&root, 300, 2000, 0);
    assert_eq!(alone(), [id_of(&boxed)]);
    assert!(laid() <= 7, "the box and the six columns down to the leaf, nothing else");
    let (moved, leaves) = layout::COST.with(|cost| cost.replace((0, 0)));
    assert!(leaves <= 2 && moved <= 6, "{leaves} leaves laid out, {moved} nodes moved");
    assert_eq!((leaf.rect().h, under.rect().y), (14, leaf.rect().y + 14));
    assert_eq!((places(), last.rect().y), (placed, last_y), "nothing above the box moved");

    // The box's own height is what its holders read: that change goes all the way up.
    high.set(70);
    pass(&root, false);
    assert!(above.iter().all(|el| !holds_layout(el)), "every holder was handed the change");
    layout::layout_root(&root, 300, 2000, 0);
    assert!(alone().is_empty());
    assert_eq!(last.rect().y, last_y + 10);

    // A box as tall as what it holds hands a change in it to its holder.
    let deep = signal(10);
    let open = column([canvas(20, 10, |_| {}).height(move || deep.get())]).width(80);
    let holder = column([canvas(30, 4, |_| {}), open.clone()]);
    let root = column([holder.clone(), canvas(10, 10, |_| {})]);
    mounted(&root);
    layout::layout_root(&root, 300, 300, 0);
    deep.set(20);
    pass(&root, false);
    assert!(!holds_layout(&open) && !holds_layout(&holder));
    layout::layout_root(&root, 300, 300, 0);
    assert!(alone().is_empty());

    // Flex items of columns given their heights, one in the other: each is a boundary, and
    // a change stops at the nearest one.
    let deep = signal(10);
    let nearest = column([canvas(20, 10, |_| {}).height(move || deep.get()), canvas(20, 4, |_| {})]).flex(1);
    let mut chain = vec![nearest.clone()];
    for _ in 0..12 {
        let held = chain[chain.len() - 1].clone();
        chain.push(column([canvas(30, 4, |_| {}), held]).flex(1));
    }
    let root = column([chain[12].clone(), canvas(10, 10, |_| {})]);
    mounted(&root);
    layout::layout_root(&root, 300, 300, 0);
    laid();
    deep.set(16);
    pass(&root, false);
    assert!(chain[1..].iter().all(holds_layout) && holds_layout(&root));
    layout::layout_root(&root, 300, 300, 0);
    assert_eq!(alone(), [id_of(&nearest)]);
    assert_eq!(laid(), 1, "the nearest boundary, alone");

    // In a column that scrolls, a flex item that does not clip is measured: a change in it
    // goes up to the scroll container. With a floor of its own it is not measured.
    for floor in [false, true] {
        let deep = signal(10);
        let item = column([canvas(20, 10, |_| {}).height(move || deep.get())]).flex(1);
        let item = if floor { item.min_height(5) } else { item };
        let scroller = column([item.clone(), canvas(20, 300, |_| {})]).height(100).scrollable(signal(0));
        let root = column([scroller.clone(), canvas(10, 10, |_| {})]);
        mounted(&root);
        layout::layout_root(&root, 300, 300, 0);
        deep.set(20);
        pass(&root, false);
        assert!(holds_layout(&root));
        assert_eq!(holds_layout(&scroller), floor);
        layout::layout_root(&root, 300, 300, 0);
        assert_eq!(alone(), [id_of(if floor { &item } else { &scroller })], "floor: {floor}");
    }
}

#[test]
fn a_box_hidden_with_what_holds_it_hands_its_change_back_to_its_holders() {
    let (tall, open) = (signal(10), signal(true));
    let leaf = canvas(20, 10, |_| {}).height(move || tall.get());
    let boxed = column([leaf.clone()]).width(50).height(40);
    let holder = column([boxed.clone()]).shown(move || open.get());
    let root = column([holder.clone(), canvas(10, 10, |_| {})]);
    mounted(&root);
    layout::layout_root(&root, 200, 200, 0);
    // The holder hides, and in the same pass the box keeps a change in it.
    open.set(false);
    tall.set(16);
    pass(&root, false);
    layout::layout_root(&root, 200, 200, 0);
    assert!(layout::ALONE.with(|ids| ids.take()).is_empty(), "a box nothing shows is not laid out alone");
    assert!(!holds_layout(&holder) && !holds_layout(&boxed), "its holders were handed the change");
    // Shown again, it stands as a whole layout puts it.
    open.set(true);
    pass(&root, false);
    layout::layout_root(&root, 200, 200, 0);
    assert_eq!(leaf.rect().h, 16);
    let (mut before, mut after) = (Vec::new(), Vec::new());
    shown_rects(&root, &mut before);
    forget_layouts(&root);
    layout::layout_root(&root, 200, 200, 0);
    shown_rects(&root, &mut after);
    assert_eq!(before, after);
}

#[test]
fn rows_waking_in_a_box_laid_out_alone_stand_where_a_whole_layout_puts_them() {
    let scroll = signal(0);
    let items = signal((0..300u32).collect::<Vec<_>>());
    let list = column([]).each_lazy(move || items.get(), |item| *item, |_| 20, |item| {
        canvas(40, 24 + (*item % 3) as i32 * 4, |_| {})
    });
    let scroller = column([list.clone()]).flex(1).scrollable(scroll);
    // Holders over the scroll container, each a flex item of a column given its height.
    let mut top = scroller.clone();
    for _ in 0..8 {
        top = column([canvas(30, 4, |_| {}), top]).flex(1);
    }
    let tree = column([top, canvas(30, 6, |_| {})]);
    mounted(&tree);
    frame(&tree);
    let alone = || layout::ALONE.with(|ids| ids.take());
    alone();
    for offset in [2000, 2400, 0, 5000] {
        scroll.set(offset);
        frame(&tree);
        // Each round laid out the scroll container where it stands, and nothing over it.
        let laid = alone();
        assert!(!laid.is_empty() && laid.iter().all(|id| *id == id_of(&scroller)), "at {offset}: {laid:?}");
        let Element::Container(c) = &scroller else { unreachable!() };
        let view = c.rect.get();
        let rows = flow_column(&list).unwrap().children.borrow().clone();
        let lazy = LAZY.with(Registry::live).remove(0);
        let awake = lazy.rows.borrow();
        let shown: Vec<usize> = (0..rows.len()).filter(|i| intersects(rows[*i].rect(), view)).collect();
        assert!(!shown.is_empty() && shown.iter().all(|i| awake[*i].awake.get()), "at {offset}: the rows in view are built");
        drop(awake);
        // Laid out whole, the tree stands where it is.
        let (mut before, mut after) = (Vec::new(), Vec::new());
        shown_rects(&tree, &mut before);
        forget_layouts(&tree);
        layout::layout_root(&tree, 100, 100, 0);
        shown_rects(&tree, &mut after);
        assert_eq!(before, after, "at {offset}");
    }
}

/// What a tree of random boxes reads. Two trees built from one seed read the same signals
/// and change alike. `tall[..5]` are the own leaves of the boundaries `random_screen` makes
/// sure of; the rest are for the boxes around them.
struct Knobs {
    tall: Vec<crate::Signal<i32>>,
    size: Vec<crate::Signal<i32>>,
    words: Vec<crate::Signal<String>>,
    on: Vec<crate::Signal<bool>>,
    rows: Vec<crate::Signal<Vec<u32>>>,
    scroll: Vec<crate::Signal<i32>>,
    // The next of `scroll` to hand out: each scroll container of a tree has its own, or the
    // anchor of one would move the other after the layout.
    scrolls: Cell<usize>,
}

fn pick<T: Copy>(list: &[T], random: &mut impl FnMut(u32) -> u32) -> T {
    list[random(list.len() as u32) as usize]
}

/// A leaf of a height that changes, a text, or a keyed list of such leaves.
fn random_leaf(random: &mut impl FnMut(u32) -> u32, knobs: &Knobs) -> Element {
    let tall = &knobs.tall[5..];
    match random(6) {
        0 => {
            let words = pick(&knobs.words, random);
            crate::text(move || words.get()).font_size(10).white_space(crate::WhiteSpace::Normal)
        }
        1 => {
            let (items, tall) = (pick(&knobs.rows, random), tall.to_vec());
            column([]).each(move || items.get(), |item: &u32| *item, move |item: &u32| {
                let high = tall[*item as usize % tall.len()];
                column([canvas(16, 3, |_| {}).height(move || high.get())]).padding_y(1)
            })
        }
        _ => {
            let high = pick(tall, random);
            canvas(6 + random(30) as i32, 4, |_| {}).height(move || high.get())
        }
    }
}

/// A random box `depth` levels down, held by a column (`in_column`) or a row: a leaf, or a
/// column or row of random boxes, which may scroll. It is held the way a relayout boundary
/// of some kind is held now and then, and it shows and hides now and then.
fn random_box(random: &mut impl FnMut(u32) -> u32, knobs: &Knobs, depth: u32, in_column: bool) -> Element {
    let container = depth < 4 && random(3) != 0;
    let el = if container {
        let vertical = random(2) == 0;
        let kids: Vec<Element> = (0..1 + random(3)).map(|_| random_box(&mut *random, knobs, depth + 1, vertical)).collect();
        let mut el = if vertical { column(kids) } else { row(kids) };
        if random(3) == 0 { el = el.gap(1 + random(3) as i32); }
        if random(3) == 0 { el = el.padding(random(3) as i32); }
        if random(4) == 0 { el = el.items_center(); }
        let next = knobs.scrolls.get();
        if vertical && next < knobs.scroll.len() && random(4) == 0 {
            knobs.scrolls.set(next + 1);
            el = el.scrollable(knobs.scroll[next]);
            if random(2) == 0 { el = el.stick_to_bottom(8); }
        }
        el
    } else {
        random_leaf(random, knobs)
    };
    let el = match random(10) {
        0 => {
            let (w, h) = (pick(&knobs.size, random), pick(&knobs.size, random));
            el.width(move || w.get()).height(move || h.get())
        }
        // Under a column that scrolls, a flex item is measured unless it has a floor or clips.
        1 | 2 if in_column => match random(3) {
            0 => el.flex(1).min_height(12),
            1 if container => el.flex(1).overflow_hidden(),
            _ => el.flex(1),
        },
        1 | 2 => el.flex(1).stretch(),
        3 if depth > 1 => el.abs_left(2).abs_top(3).abs_right(4).abs_bottom(5),
        4 => el.height(10 + random(30) as i32),
        _ => el,
    };
    if random(6) == 0 {
        let on = pick(&knobs.on, random);
        el.visible(move || on.get())
    } else {
        el
    }
}

/// Random boxes around one relayout boundary of each kind, each with a leaf of its own
/// (`tall[i]`): a box pinned on both axes, a flex item of a column, a stretched flex item of
/// a row, a scroll container, a box between absolute edges. Returns the tree and those five.
fn random_screen(seed: u32, knobs: &Knobs) -> (Element, Vec<Element>) {
    let mut random = lcg(seed);
    knobs.scrolls.set(1);
    let own = |i: usize| {
        let high = knobs.tall[i];
        canvas(12, 4, |_| {}).height(move || high.get())
    };
    let (w, h) = (knobs.size[0], knobs.size[1]);
    let pinned = column([own(0), random_box(&mut random, knobs, 1, true)]).width(move || w.get()).height(move || h.get());
    let shared = column([own(1), random_box(&mut random, knobs, 1, true)]).flex(1);
    let stretched = column([own(2), random_box(&mut random, knobs, 1, true)]).flex(1).stretch();
    let side = row([stretched.clone(), random_box(&mut random, knobs, 1, false)]).height(36);
    let scroller = column([own(3), random_box(&mut random, knobs, 1, true), random_box(&mut random, knobs, 1, true)])
        .flex(1)
        .scrollable(knobs.scroll[0])
        .stick_to_bottom(10);
    let edged = column([own(4), random_box(&mut random, knobs, 1, true)]).abs_left(6).abs_top(8).abs_right(10).abs_bottom(12);
    let tree = column([pinned.clone(), shared.clone(), side, scroller.clone(), random_box(&mut random, knobs, 1, true), edged.clone()]).gap(2);
    (tree, vec![pinned, shared, stretched, scroller, edged])
}

/// Each container under `el` and whether it is a relayout boundary, as the update pass
/// hands that down from `bound`.
fn handed_down(el: &Element, bound: bool, out: &mut Vec<(usize, bool)>) {
    match el {
        Element::Show(n) => handed_down(&n.inner, bound, out),
        Element::Reactive(n) => handed_down(&n.inner.borrow(), bound, out),
        Element::Container(c) => {
            out.push((id_of(el), bound));
            for child in c.children.borrow().iter() { handed_down(child, layout::boundary(c, bound, child), out); }
        }
        Element::Leaf(_) => {}
    }
}

/// The same, each found from its holders up.
fn found_up(el: &Element, out: &mut Vec<(usize, bool)>) {
    match el {
        Element::Show(n) => found_up(&n.inner, out),
        Element::Reactive(n) => found_up(&n.inner.borrow(), out),
        Element::Container(c) => {
            out.push((id_of(el), layout::is_boundary(el)));
            for child in c.children.borrow().iter() { found_up(child, out); }
        }
        Element::Leaf(_) => {}
    }
}

#[test]
fn a_tree_whose_boundaries_are_laid_out_alone_stands_as_the_tree_laid_out_whole() {
    let knobs = Knobs {
        tall: (0..24).map(|i| signal(4 + i % 7 * 3)).collect(),
        size: (0..6).map(|i| signal(30 + i * 11)).collect(),
        words: (0..4).map(|i| signal("ab cdef g hij ".repeat(1 + i % 3))).collect(),
        on: (0..6).map(|i| signal(i % 3 != 0)).collect(),
        rows: (0..3u32).map(|i| signal((0..3 + i).collect())).collect(),
        scroll: (0..8).map(|_| signal(0)).collect(),
        scrolls: Cell::new(0),
    };
    // Two of the same tree on the same signals: one laid out as frames lay it out, a change
    // in a boundary laid out alone, the other laid out whole every time.
    let (patched, boundaries) = random_screen(0x5BD1_E995, &knobs);
    let (whole, _) = random_screen(0x5BD1_E995, &knobs);
    for tree in [&patched, &whole] {
        mounted(tree);
        layout::layout_root(tree, 160, 320, 0);
    }
    let rects = |tree: &Element| {
        let mut out = Vec::new();
        shown_rects(tree, &mut out);
        out
    };
    let whole_again = |size: (i32, i32)| {
        pass(&whole, false);
        forget_layouts(&whole);
        layout::layout_root(&whole, size.0, size.1, 0);
    };
    let mut random = lcg(0x68E3_1DA4);
    let mut size = (160, 320);
    let _win = TestWindow::new(size.0, size.1);
    layout::ALONE.with(|ids| ids.borrow_mut().clear());
    let mut alone = 0;
    for step in 0..600 {
        for _ in 0..1 + random(3) {
            match random(20) {
                // A pinned box's own size: what its holder reads.
                0 | 1 => pick(&knobs.size, &mut random).set(16 + random(60) as i32),
                2 | 3 => {
                    let words = pick(&knobs.words, &mut random);
                    let text: Vec<&str> = (0..random(12)).map(|i| ["ab", "cdef", "g", "hij"][((i + random(4)) % 4) as usize]).collect();
                    words.set(text.join(" "));
                }
                4 | 5 => pick(&knobs.on, &mut random).update(|on| *on = !*on),
                6 | 7 => {
                    let items = pick(&knobs.rows, &mut random);
                    let (at, fresh) = (random(8) as usize, 100 + random(900));
                    items.update(|items| {
                        if items.len() > 1 && at % 2 == 0 {
                            items.remove(at % items.len());
                        } else if !items.contains(&fresh) {
                            items.insert(at % (items.len() + 1), fresh);
                        }
                    });
                }
                8 => pick(&knobs.scroll, &mut random).set(random(150) as i32),
                9 => pick(&knobs.scroll, &mut random).set(-1),
                _ => pick(&knobs.tall, &mut random).set(2 + random(30) as i32),
            }
        }
        let next = if step % 97 == 96 { (140, 300) } else { (160, 320) };
        let resized = next != size;
        size = next;
        let (dmg, expected) = damaged_frame(&patched, size.0, size.1);
        // A new size reaches the tree as `resize_surface` lays it out, and paints it all.
        if resized { layout::layout_root(&patched, size.0, size.1, 0); }
        let missed = unrepainted(&expected, &dmg.rects);
        assert!(resized || missed.is_empty(), "step {step}: {missed:?} changed and was not repainted");
        assert!(TOUCHES.with(|touches| touches.borrow().is_empty()), "step {step}: every note was read");
        alone += layout::ALONE.with(|ids| ids.take()).len();
        whole_again(size);
        assert_eq!(rects(&patched), rects(&whole), "step {step}");
        if step % 20 == 0 {
            let (mut down, mut up) = (Vec::new(), Vec::new());
            handed_down(&patched, true, &mut down);
            found_up(&patched, &mut up);
            assert_eq!(down, up, "step {step}: what a pass hands down is what the holders say");
        }
    }
    assert!(alone > 200, "{alone} boundaries laid out alone");
    // A change in the own leaf of each kind of boundary stops at it.
    for (i, kind) in boundaries.iter().enumerate() {
        knobs.tall[i].update(|high| *high += 3);
        let (dmg, expected) = damaged_frame(&patched, size.0, size.1);
        assert!(unrepainted(&expected, &dmg.rects).is_empty(), "kind {i}");
        assert_eq!(layout::ALONE.with(|ids| ids.take()), [id_of(kind)], "kind {i}");
        whole_again(size);
        assert_eq!(rects(&patched), rects(&whole), "kind {i}");
    }
}

/// What a test compares of the anchors: whose they are, at what offset, whether they follow
/// the end, and what is in view at which offset.
fn anchors_seen(anchors: &[ScrollAnchor]) -> Vec<(usize, i32, bool, Vec<(usize, i32)>)> {
    anchors
        .iter()
        .map(|a| (a.node.as_ptr() as usize, a.raw, a.follow, a.children.iter().map(|(el, y)| (id_of(el), *y)).collect()))
        .collect()
}

fn xorshift(seed: u64) -> impl FnMut(u64) -> u64 {
    let mut state = seed;
    move |n| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % n
    }
}

#[test]
fn the_anchors_a_pass_leaves_unused_are_what_a_capture_finds_before_the_next() {
    use crate::{text, Signal};
    let (w, h) = (200, 100);
    let _win = TestWindow::new(w, h);
    let items: Signal<Vec<u32>> = signal((0..40).collect());
    let (tone, words, shown) = (signal(0u32), signal(0u32), signal(true));
    let (at, side_at) = (signal(0), signal(0));
    let list = column([]).each(
        move || items.get(),
        |i| *i,
        move |i| {
            let i = *i;
            column([text(move || format!("row {i} {}", if i % 5 == 0 { words.get() } else { 0 })).font_size(10)])
                .height(10 + (i % 3) as i32 * 6)
                .background(move || if i % 2 == 0 { tone.get() } else { 0x202020 })
        },
    );
    let banner = column([]).height(14).visible(move || shown.get());
    let scroller = column([banner, list.clone()]).flex(1).stretch().scrollable(at).stick_to_bottom(8);
    let side = column((0..30).map(|i| column([]).height(12 + i % 4)).collect::<Vec<_>>()).width(40).stretch().scrollable(side_at);
    let tree = column([row([side, scroller]).flex(1).stretch()]).background(0x101010);
    KEPT_ANCHORS.set(None);
    mounted(&tree);
    layout_noting(&tree, w, h, 0, Vec::new(), &mut damage::Damage::new(), None);
    REUSED_ANCHORS.set(0);
    let mut next = xorshift(0x9E37_79B9_7F4A_7C15);
    // As `update_frame`: the anchors before the pass, used by its layout or handed on.
    let frame = |tree: &Element| {
        let kept = kept_anchors(tree);
        let fresh = capture_known_scrolls(tree);
        assert_eq!(anchors_seen(&kept.anchors), anchors_seen(&fresh));
        let (mut dmg, mut relayout) = (damage::Damage::new(), false);
        update_node(tree, &mut dmg, &mut relayout, &mut Vec::new(), &mut Vec::new(), false);
        if relayout {
            layout_noting(tree, w, h, 0, kept.anchors, &mut dmg, None);
        } else {
            KEPT_ANCHORS.set(Some(kept));
        }
    };
    for step in 0..2000u32 {
        match next(12) {
            // Paint alone, or nothing at all.
            0..=4 => tone.set(tone.get_untracked() + 1),
            5 => {}
            6 => words.set(words.get_untracked() + 1),
            7 => items.update(|v| {
                let at = next(v.len() as u64 + 1) as usize;
                v.insert(at, 1000 + step);
            }),
            8 => items.update(|v| {
                if v.len() > 5 {
                    let at = next(v.len() as u64) as usize;
                    v.remove(at);
                }
            }),
            9 => if next(2) == 0 { at.set(next(400) as i32) } else { side_at.set(next(200) as i32) },
            10 => shown.set(!shown.get_untracked()),
            _ => {
                // A landing: the app scrolls a row into view.
                let kids = flow_column(&list).map(|c| c.children.borrow().clone()).unwrap_or_default();
                if !kids.is_empty() {
                    kids[next(kids.len() as u64) as usize].scroll_into_view_within(&tree, element::ScrollTo::Start, 0);
                }
            }
        }
        frame(&tree);
    }
    assert!(REUSED_ANCHORS.get() >= 100, "the cache is used: {} passes", REUSED_ANCHORS.get());
}

#[test]
fn a_kept_scroll_plan_is_the_plan_made_afresh() {
    use crate::{text, Signal};
    let (w, h) = (300, 200);
    let _win = TestWindow::new(w, h);
    let rows: Signal<Vec<u32>> = signal((0..60).collect());
    let (words, tone, card_tone) = (signal(0u32), signal(0u32), signal(0x202020u32));
    let (card_h, fade, open, round) = (signal(40), signal(1.0f32), signal(true), signal(8));
    let (at, side_at) = (signal(0), signal(0));
    let list = column([]).each(
        move || rows.get(),
        |i| *i,
        move |i| {
            let i = *i;
            column([text(move || format!("{i} {}", words.get() % (i + 2))).font_size(10)])
                .height(12)
                .background(move || tone.get() + i)
        },
    );
    let main = column([list.clone()]).flex(1).stretch().scrollable(at);
    let side = column((0..40).map(|_| column([]).height(16).background(0x303030)).collect::<Vec<_>>())
        .width(60)
        .stretch()
        .scrollable(side_at);
    let card = column([]).width(80).height(move || card_h.get()).abs_right(10).abs_top(10).background(move || card_tone.get());
    let tick = column([]).width(10).height(4).abs_left(2).abs_top(50).background(0x808080).visible(move || open.get());
    let area = column([main.clone(), card, tick]).flex(1).stretch().radius(move || round.get()).opacity(move || fade.get());
    let tree = column([row([side.clone(), area]).flex(1).stretch()]).background(0x101010);
    // Earlier tests on this thread may have left it set, and nothing is kept then.
    HAS_FIXED_BACKGROUNDS.set(false);
    forget_plans();
    mounted(&tree);
    layout::layout_root(&tree, w, h, 0);
    let (Element::Container(s), Element::Container(s2)) = (&main, &side) else { unreachable!() };
    let scrollers = [(s.clone(), at), (s2.clone(), side_at)];
    let looks = Cell::new(0u64);
    let check = |c: &Rc<ContainerNode>| {
        looks.set(looks.get() + 1);
        let r = c.rect.get().intersect(window_rect());
        let kept = planned(&tree, c, r);
        let layer = scroll_layer(&tree, c, r);
        let fresh = (layer, if layer == Some(true) { None } else { plane_of(&tree, c, r) });
        assert!(same_planned(&kept, &fresh), "kept {} made {}", describe_planned(&kept), describe_planned(&fresh));
    };
    // What a wheel step does to the plans and the offset (`scroll_now`), without a window.
    let wheel = |c: &Rc<ContainerNode>, sig: Signal<i32>, by: i32| {
        check(c);
        let new = (scroll_offset(c) + by).clamp(0, c.scroll_max.get().max(0));
        if let Some(key) = c.layout_key.get() { c.layout_key.set(Some(element::LayoutKey { scroll: new, ..key })); }
        sig.set(new);
        forget_plans_but(c);
        layout::set_scroll(c, new);
    };
    MADE_PLANS.set(0);
    let mut next = xorshift(0x2545_F491_4F6C_DD1D);
    for step in 0..2000u32 {
        let (c, sig) = &scrollers[(next(4) == 0) as usize];
        match next(14) {
            0..=4 => wheel(c, *sig, next(61) as i32 - 30),
            5 => words.set(words.get_untracked() + 1),
            6 => tone.set(tone.get_untracked() + 1),
            7 => card_tone.set(card_tone.get_untracked() ^ 0x10),
            8 => card_h.set(20 + next(60) as i32),
            9 => fade.set(if fade.get_untracked() == 1.0 { 0.5 } else { 1.0 }),
            10 => open.set(!open.get_untracked()),
            11 => round.set(next(3) as i32 * 6),
            12 => rows.update(|v| {
                if next(2) == 0 && v.len() > 10 {
                    v.remove(next(v.len() as u64) as usize);
                } else {
                    v.insert(next(v.len() as u64 + 1) as usize, 1000 + step);
                }
            }),
            _ => {
                // A resize: the layout from the root.
                let size_w = w + next(3) as i32 * 10;
                TEST_WINDOW.set((size_w, h));
                layout_noting(&tree, size_w, h, 0, Vec::new(), &mut damage::Damage::new(), None);
            }
        }
        let (size_w, size_h) = TEST_WINDOW.get();
        damaged_frame(&tree, size_w, size_h);
        for (c, _) in &scrollers {
            check(c);
        }
    }
    let (made, looks) = (MADE_PLANS.get(), looks.get());
    assert!(looks - made >= 500, "kept plans are used: {made} made for {looks} looks");
}

#[test]
fn wheel_steps_plan_once_and_only_a_change_outside_the_list_makes_the_plan_again() {
    use crate::text;
    let (w, h) = (300, 200);
    let _win = TestWindow::new(w, h);
    let (words, hover, card_tone, at) = (signal(0u32), signal(0u32), signal(0x202020u32), signal(0));
    let rows = (0..60u32).map(|i| {
        column([text(move || format!("{i} {}", words.get())).font_size(10)]).height(12).background(move || if i == 3 { hover.get() } else { 0 })
    });
    let main = column(rows.collect::<Vec<_>>()).flex(1).stretch().scrollable(at);
    let card = column([]).width(80).height(40).abs_right(10).abs_top(10).background(move || card_tone.get());
    let tree = column([column([main.clone(), card]).flex(1).stretch()]).background(0x101010);
    HAS_FIXED_BACKGROUNDS.set(false);
    forget_plans();
    mounted(&tree);
    layout::layout_root(&tree, w, h, 0);
    let Element::Container(c) = &main else { unreachable!() };
    let step = |by: i32| {
        let r = c.rect.get().intersect(window_rect());
        let planned = planned(&tree, c, r);
        assert!(planned.1.as_ref().is_some_and(|plane| plane.fixed.len() == 1), "the card is painted over the list");
        let new = (scroll_offset(c) + by).clamp(0, c.scroll_max.get().max(0));
        if let Some(key) = c.layout_key.get() { c.layout_key.set(Some(element::LayoutKey { scroll: new, ..key })); }
        at.set(new);
        forget_plans_but(c);
        layout::set_scroll(c, new);
    };
    MADE_PLANS.set(0);
    for _ in 0..20 { step(7); }
    assert_eq!(MADE_PLANS.get(), 1, "one plan for a run of steps");
    // What the list holds changes: its text, a row's background. The plan stays.
    words.set(1);
    hover.set(0x404040);
    damaged_frame(&tree, w, h);
    step(-7);
    assert_eq!(MADE_PLANS.get(), 1, "what the list shows moves with it");
    // What is painted over it changes.
    card_tone.set(0x303030);
    damaged_frame(&tree, w, h);
    step(-7);
    assert_eq!(MADE_PLANS.get(), 2);
    // A layout from the root.
    layout::layout_root(&tree, w + 20, h, 0);
    step(7);
    assert_eq!(MADE_PLANS.get(), 3);
}

#[test]
fn a_row_drawn_from_its_tape_shows_what_painting_it_shows() {
    use crate::{text, Signal};
    let (w, h) = (300, 200);
    let _rec = TestRecorder::new(w, h);
    HAS_FIXED_BACKGROUNDS.set(false);
    forget_tapes();
    let items: Signal<Vec<u32>> = signal((0..30).collect());
    let (words, tone, at) = (signal(0u32), signal(0x303030u32), signal(0));
    let notes: Signal<Vec<u32>> = signal(vec![1, 2, 3]);
    let list = column([]).each_item(
        move || items.get(),
        |i| *i,
        move |item| {
            let i = item.get_untracked();
            let label = text(move || format!("row {} {}", item.with(|i| *i), if i % 4 == 0 { words.get() } else { 0 })).font_size(10);
            let line = row([label, text(move || format!("was {i}")).font_size(10).strike()]).gap(6);
            // Rows held by a row: taped inside its tape, or drawn from their own.
            let inner = if i % 5 == 0 {
                column([]).each(move || notes.get(), |j| *j, move |j| {
                    let j = *j;
                    text(move || format!("- {j}")).font_size(8)
                })
            } else {
                column([])
            };
            let body = column([line, inner]).padding(4).background(move || if i % 3 == 0 { tone.get() } else { 0x202020 });
            let body = if i % 7 == 0 { body.radius(6).overflow_hidden().border(1, 0x808080) } else { body };
            // What no tape holds (a canvas draws what it likes): drawn the usual way.
            if i % 11 == 0 { column([body, canvas(10, 4, |r| crate::raster::fill(r, 0xFF0000))]) } else { body }
        },
    );
    let tree = column([column([list]).flex(1).stretch().scrollable(at)]).background(0x101010);
    mounted(&tree);
    layout::layout_root(&tree, w, h, 0);
    let paint = |r: Rect, taped: bool| {
        TAPES_OFF.set(!taped);
        win::push_clip(r);
        paint_clip(&tree, 0x101010, DEFAULT_FG, false, Some(r));
        win::pop_clip();
        crate::render::record::take_shown()
    };
    REPLAYED_ROWS.set(0);
    TAPE_CHECK_ON.set(true);
    TAPE_CHECK_FAILS.set(0);
    let mut drawn = 0;
    let mut next = xorshift(0x1234_5678_9ABC_DEF1);
    for step in 0..600u32 {
        match next(10) {
            0 => words.set(words.get_untracked() + 1),
            1 => tone.set(tone.get_untracked() ^ 0x0F_0F0F),
            2 => items.update(|v| v.insert(next(v.len() as u64 + 1) as usize, 100 + step)),
            3 => items.update(|v| {
                if v.len() > 10 {
                    v.remove(next(v.len() as u64) as usize);
                }
            }),
            4 => notes.update(|v| v.push(10 + step)),
            5..=7 => at.set(next(600) as i32),
            // Nothing changed: the rows are painted again as they were.
            _ => {}
        }
        pass(&tree, false);
        layout::layout_root(&tree, w, h, 0);
        for _ in 0..2 {
            let (x, y) = (next(w as u64) as i32, next(h as u64) as i32);
            let r = Rect { x, y, w: 1 + next((w - x) as u64) as i32, h: 1 + next((h - y) as u64) as i32 };
            let painted = paint(r, false);
            let replayed = paint(r, true);
            assert_eq!(painted, replayed, "step {step}, region {r:?}");
            drawn += painted.len();
        }
    }
    // Every row drawn from its tape was taped again where it stood, and drew the same.
    assert_eq!(TAPE_CHECK_FAILS.get(), 0, "rows that drew other than their tape");
    assert!(REPLAYED_ROWS.get() >= 100, "rows were drawn from tapes: {}", REPLAYED_ROWS.get());
    assert!(drawn >= 2_000, "what was compared showed something: {drawn} draws");
}

#[test]
fn a_row_painted_between_a_change_and_the_pass_that_reads_it_is_not_kept_as_it_was() {
    let (w, h) = (100, 80);
    let _rec = TestRecorder::new(w, h);
    HAS_FIXED_BACKGROUNDS.set(false);
    forget_tapes();
    let marked = signal(0);
    let list = column([]).each(move || (0..4).collect(), |i| *i, move |i| {
        let i = *i;
        column([]).height(20).stretch().background(move || if marked.get() == i { 0xFF0000 } else { 0x202020 })
    });
    let tree = column([list]).background(0x101010);
    mounted(&tree);
    layout::layout_root(&tree, w, h, 0);
    let paint = |taped: bool| {
        TAPES_OFF.set(!taped);
        let all = Rect { x: 0, y: 0, w, h };
        win::push_clip(all);
        paint_clip(&tree, 0x101010, DEFAULT_FG, false, Some(all));
        win::pop_clip();
        crate::render::record::take_shown()
    };
    // What a handler of the frame sets once its pass is over: the hover a scroll changes.
    marked.set(2);
    for _ in 0..3 { paint(true); }
    pass(&tree, false);
    assert_eq!(paint(true), paint(false));
}

#[test]
fn a_still_pointer_enters_what_scrolls_under_it_and_does_not_move_over_it() {
    use std::rc::Rc;
    let (entered, moved) = (Rc::new(RefCell::new(Vec::new())), Rc::new(RefCell::new(Vec::new())));
    let rows: Vec<Element> = (0..6)
        .map(|i| {
            let (entered, moved) = (entered.clone(), moved.clone());
            column([])
                .height(20)
                .stretch()
                .on_hover(move |inside| if inside { entered.borrow_mut().push(i) })
                .on_pointer_move(move |x, y| moved.borrow_mut().push((i, x, y)))
        })
        .collect();
    let at = signal(0);
    let list = column(rows).height(40).stretch().scrollable(at);
    let tree = column([list.clone()]);
    mounted(&tree);
    layout::layout_root(&tree, 100, 40, 0);
    clear_hover();
    sample_hover(&tree, 5, 7, true);
    assert_eq!((entered.take(), moved.take()), (vec![0], vec![(0, 5, 7)]));
    let Element::Container(c) = &list else { unreachable!() };
    at.set(40);
    layout::set_scroll(c, 40);
    sample_hover(&tree, 5, 7, false);
    assert_eq!((entered.take(), moved.take()), (vec![2], vec![]), "the row came, the pointer did not");
    sample_hover(&tree, 6, 7, true);
    assert_eq!((entered.take(), moved.take()), (vec![], vec![(2, 6, 7)]));
    clear_hover();
}

#[test]
fn a_text_that_keeps_its_box_damages_from_its_first_changed_line_and_paints_what_its_clip_shows() {
    use crate::{rich_text, text, Span, WhiteSpace};
    let (w, h) = (300, 400);
    let _rec = TestRecorder::new(w, h);
    let value = signal(String::from("a start that is long enough to wrap in the column"));
    let para = text(move || value.get()).font_size(10).white_space(WhiteSpace::Normal).height(330);
    let styled = rich_text(move || value.with(|v| v.split(' ').map(|word| Span::new(format!("{word} ")).weight(if word.len() % 2 == 0 { 600 } else { 400 })).collect()))
        .font_size(10);
    let tree = column([column([para.clone(), styled]).width(200)]).background(0x101010);
    mounted(&tree);
    layout::layout_root(&tree, w, h, 0);
    let lines = |el: &Element| el.with_leaf::<crate::element::TextNode, _>(|_, n| n.wrapped()).unwrap();
    let words = ["alpha", "be", "gamma", "delta", "e", "zeta", "eta", "theta"];
    let mut next = xorshift(0x5DEE_CE66_D1CE_4E5B);
    let mut narrowed = 0;
    for step in 0..400u32 {
        let before = lines(&para);
        value.update(|v| match next(6) {
            0 => {
                let at = next(v.len() as u64 + 1) as usize;
                v.insert_str(at, "x");
            }
            1 => {
                if v.len() > 60 {
                    v.truncate(v.len() - 3);
                }
            }
            _ => {
                v.push(' ');
                v.push_str(words[next(8) as usize]);
            }
        });
        let (mut dmg, mut relayout) = (damage::Damage::new(), false);
        update_node(&tree, &mut dmg, &mut relayout, &mut Vec::new(), &mut Vec::new(), false);
        layout::layout_root(&tree, w, h, 0);
        // A cut the value was too short for changed nothing.
        let Some(damaged) = bounds(&dmg) else { continue };
        let rect = para.rect();
        if damaged.y > rect.y + 1 {
            narrowed += 1;
        }
        // A line that ends above what was repainted is the line it was, where it was.
        for (i, line) in lines(&para).iter().enumerate() {
            if rect.y + (i as i32 + 1) * 10 <= damaged.y {
                assert_eq!(Some(line), before.get(i), "step {step}, line {i} is above the damage {damaged:?}");
            }
        }
        // Leaving out the lines the clip does not reach draws what drawing all of them does.
        for _ in 0..2 {
            let (x, y) = (next(w as u64) as i32, next(h as u64) as i32);
            let r = Rect { x, y, w: 1 + next((w - x) as u64) as i32, h: 1 + next((h - y) as u64) as i32 };
            let paint = |all: bool| {
                crate::element::ALL_LINES.set(all);
                win::push_clip(r);
                paint_clip(&tree, 0x101010, DEFAULT_FG, false, Some(r));
                win::pop_clip();
                crate::render::record::take_shown()
            };
            let every = paint(true);
            let shown = paint(false);
            assert_eq!(every, shown, "step {step}, clip {r:?}");
        }
    }
    assert!(narrowed >= 100, "the damage was narrowed {narrowed} times");
}

#[test]
fn a_scroll_container_is_found_walking_up_from_it_as_walking_down_from_the_root_finds_it() {
    let mut next = xorshift(0x0DDB_A11C_0FFE_E123);
    let mut found = 0;
    for round in 0..60 {
        // A random tree: columns and rows, some hidden, some absolute and out of their holder,
        // some clipping, with scroll containers among them.
        let shown: Vec<crate::Signal<bool>> = (0..8).map(|_| signal(true)).collect();
        let mut scrollers = Vec::new();
        fn grow(depth: u32, next: &mut impl FnMut(u64) -> u64, shown: &[crate::Signal<bool>], scrollers: &mut Vec<Element>) -> Element {
            if depth == 0 || next(4) == 0 {
                return canvas(10 + next(40) as i32, 5 + next(40) as i32, |_| {});
            }
            let kids: Vec<Element> = (0..1 + next(3)).map(|_| grow(depth - 1, next, shown, scrollers)).collect();
            let mut el = if next(2) == 0 { column(kids) } else { row(kids) };
            if next(4) == 0 {
                el = el.height(next(80) as i32).overflow_hidden();
            }
            if next(5) == 0 {
                el = el.abs_left(next(300) as i32).abs_top(next(300) as i32).width(20 + next(60) as i32);
            }
            if next(3) == 0 {
                el = el.height(10 + next(100) as i32).scrollable(signal(0));
                scrollers.push(el.clone());
            }
            if next(5) == 0 {
                let flag = shown[next(shown.len() as u64) as usize];
                el = el.visible(move || flag.get());
            }
            el
        }
        let tree = column([grow(6, &mut next, &shown, &mut scrollers), grow(5, &mut next, &shown, &mut scrollers)]);
        mounted(&tree);
        layout::layout_root(&tree, 400, 300, 0);
        for step in 0..20 {
            if step % 5 == 4 {
                shown[next(8) as usize].update(|on| *on = !*on);
                pass(&tree, false);
                layout::layout_root(&tree, 400, 300, 0);
            }
            for el in &scrollers {
                let Some(c) = el.with_container(Rc::clone) else { continue };
                let around = c.rect.get();
                for r in [around, Rect { x: next(400) as i32, y: next(300) as i32, w: 1 + next(100) as i32, h: 1 + next(100) as i32 }] {
                    let down = scroll_layer(&tree, &c, r).is_some();
                    assert_eq!(reaches(&tree, &c, r), down, "round {round}, step {step}, {r:?}");
                    found += down as u32;
                }
            }
        }
    }
    assert!(found >= 200, "scroll containers found: {found}");
}

/// The draws of painting the whole window again, in `r`.
fn picture(tree: &Element, r: Rect) -> Vec<String> {
    if r.w <= 0 || r.h <= 0 { return Vec::new(); }
    win::push_clip(r);
    paint_clip(tree, 0x101010, DEFAULT_FG, false, Some(r));
    win::pop_clip();
    crate::render::record::take_shown()
}

/// `picture` of each column of the window, from the left, in pieces: what `covered` holds
/// is left out.
fn columns(tree: &Element, covered: &[Rect]) -> Vec<Vec<Vec<String>>> {
    let window = window_rect();
    (window.x..window.x + window.w)
        .map(|x| uncovered_regions(Rect { x, w: 1, ..window }, covered.iter().copied()).into_iter().map(|piece| picture(tree, piece)).collect::<Vec<_>>())
        .collect()
}

/// The hover with the pointer at `at`, as `sample_hover` leaves it, with no window to set a
/// cursor in; none without a pointer.
fn hover_at(tree: &Element, at: Option<(i32, i32)>) {
    let mut chain = Vec::new();
    if let Some((x, y)) = at {
        let (mut hand, mut beam) = (false, false);
        hover_walk(tree, x, y, root_bg(tree), false, &mut chain, &mut hand, &mut beam);
    }
    HOVER_IDS.set(chain.iter().map(|entry| entry.id).collect());
    HOVER.set(chain);
}

fn clear_hover() {
    HOVER_IDS.set(IdSet::default());
    HOVER.set(Vec::new());
}

/// The scroll of `c` put at `value` the way a wheel step puts it: no pass follows.
fn put_offset(c: &Rc<ContainerNode>, sig: crate::Signal<i32>, value: i32) {
    if let Some(key) = c.layout_key.get() { c.layout_key.set(Some(element::LayoutKey { scroll: value, ..key })); }
    sig.set(value);
    layout::set_scroll(c, value);
}

/// What steps and slides moved, handed over, drew from the root and drew from their scroll
/// container alone since the last call.
#[allow(clippy::type_complexity)]
fn take_scroll_logs() -> (Vec<(Rect, i32)>, Vec<Vec<Rect>>, Vec<Rect>, Vec<Rect>) {
    (MOVED.with(RefCell::take), HANDED.with(RefCell::take), FROM_ROOT.with(RefCell::take), ALONE_DRAWN.with(RefCell::take))
}

fn holds_point(rects: &[Rect], x: i32, y: i32) -> bool {
    rects.iter().any(|r| r.contains(x, y))
}

/// A wheel step that moved the picture: the view, the band that moved, by how much, the
/// offsets and hover before and after, and what the step moved, handed over and drew.
struct Stepped {
    r: Rect,
    band: Rect,
    dy: i32,
    old: i32,
    new: i32,
    old_ids: IdSet<usize>,
    /// What the step took the hover from or gave it to, and that paints for it.
    changed: Vec<Element>,
    moved: Vec<(Rect, i32)>,
    handed: Vec<Vec<Rect>>,
    whole: Vec<Rect>,
    alone: Vec<Rect>,
}

/// A wheel step of `by` px over `c` with the pointer at `at`, as `scroll_now` takes one with
/// a flat plan, without a window. `None` when it goes nowhere or has no such plan (the
/// offset is put where the step would put it).
fn wheel_step(tree: &Element, c: &Rc<ContainerNode>, sig: crate::Signal<i32>, by: i32, at: Option<(i32, i32)>) -> Option<Stepped> {
    let old = scroll_offset(c);
    let new = (old + by).clamp(0, c.scroll_max.get().max(0));
    if new == old { return None; }
    let r = c.rect.get().intersect(window_rect());
    let dy = old - new;
    let (layer, plane) = planned(tree, c, r);
    let plan = if layer == Some(true) { None } else { plane.and_then(|plane| plan_from(plane, r, dy)) };
    let Some(ScrollPlan::Flat { copy, inner, corners, ancestors, fixed }) = plan else {
        put_offset(c, sig, new);
        forget_plans_but(c);
        hover_at(tree, at);
        return None;
    };
    let old_hover = HOVER.with(|entries| entries.borrow().clone());
    let old_ids = HOVER_IDS.with(|ids| ids.borrow().clone());
    let old_bar = scrollbar(c);
    let corners_before: Vec<bool> = corners.iter().map(|&corner| children_paint_in(c, corner)).collect();
    put_offset(c, sig, new);
    forget_plans_but(c);
    hover_at(tree, at);
    let band = moved_band(c, r, copy, dy, &[], true);
    take_scroll_logs();
    scroll_repair_flat(ScrollRepair {
        root: tree,
        c,
        r,
        band,
        copy,
        inner,
        corners: &corners,
        ancestors: &ancestors,
        fixed: &fixed,
        corners_before: &corners_before,
        old_bar,
        dy,
        old_hover: &old_hover,
        old_ids: &old_ids,
    });
    crate::render::record::take_shown();
    let (moved, handed, whole, alone) = take_scroll_logs();
    let mut changed = Vec::new();
    for_each_hover_change(&old_hover, &old_ids, |entry, _| changed.push(entry.el.clone()));
    Some(Stepped { r, band, dy, old, new, old_ids, changed, moved, handed, whole, alone })
}

/// After step `s` of `c`, the window shows what painting it all again shows. Pixel by pixel,
/// by what drew there last: a draw from the root shows anything; a draw of `c` alone shows
/// nothing of `still` (what paints over or under the content and stays put); the move shows
/// nothing of `still`, of the scrollbar or of what the step changed the hover of, where it
/// took the picture to or from; where nothing drew or moved, what painting it again shows
/// is what it showed before the step, but under `covered`, which hides all under it. And
/// all of it is handed over at once, in rects that do not overlap.
#[allow(clippy::too_many_arguments)]
fn check_step(tree: &Element, c: &Rc<ContainerNode>, sig: crate::Signal<i32>, s: &Stepped, still: &[Rect], covered: &[Rect], label: &str) {
    let window = window_rect();
    assert_eq!(s.handed.len(), 1, "{label}: one hand-over");
    let handed = &s.handed[0];
    for (i, a) in handed.iter().enumerate() {
        for b in &handed[i + 1..] {
            assert!(!intersects(*a, *b), "{label}: {a:?} and {b:?} overlap in one hand-over");
        }
    }
    for rect in s.moved.iter().map(|moved| moved.0).chain(s.whole.iter().copied()).chain(s.alone.iter().copied()) {
        let out: Vec<Rect> = uncovered_regions(rect.intersect(window), handed.iter().copied()).into_iter().filter(|r| r.w > 0 && r.h > 0).collect();
        assert!(out.is_empty(), "{label}: {rect:?} was drawn or moved, and {out:?} of it was not handed over");
    }
    let copied: Vec<Rect> = s.moved.iter().map(|&(m, dy)| Rect { y: m.y + dy.max(0), h: m.h - dy.abs(), ..m }).collect();
    let bar: Vec<Rect> = scrollbar(c).map(|bar| bar.track).into_iter().collect();
    let hovered: Vec<Rect> = s.changed.iter().map(union_rect).collect();
    for rect in s.alone.iter().chain(&copied) {
        let rect = rect.intersect(window);
        for y in rect.y..rect.y + rect.h {
            for x in rect.x..rect.x + rect.w {
                if holds_point(&s.whole, x, y) { continue; }
                if holds_point(&s.alone, x, y) {
                    assert!(!holds_point(still, x, y), "{label}: ({x}, {y}) was drawn by the scroll container alone, under what stays put");
                } else {
                    let stays = |y: i32| holds_point(still, x, y) || holds_point(&bar, x, y);
                    assert!(!stays(y) && !stays(y - s.dy) && !holds_point(&hovered, x, y), "{label}: ({x}, {y}) shows the move of what stays put or changed its hover");
                }
            }
        }
    }
    let mut taken = s.whole.clone();
    taken.extend(&s.alone);
    taken.extend(&copied);
    taken.extend(covered);
    let untouched: Vec<Rect> = uncovered_regions(window, taken.into_iter()).into_iter().filter(|r| r.w > 0 && r.h > 0).collect();
    let after: Vec<Vec<String>> = untouched.iter().map(|&r| picture(tree, r)).collect();
    let now_ids = HOVER_IDS.replace(s.old_ids.clone());
    put_offset(c, sig, s.old);
    let before: Vec<Vec<String>> = untouched.iter().map(|&r| picture(tree, r)).collect();
    put_offset(c, sig, s.new);
    HOVER_IDS.set(now_ids);
    for ((r, before), after) in untouched.iter().zip(&before).zip(&after) {
        assert_eq!(before, after, "{label}: {r:?} was left as it was, and painting it again shows something else");
    }
}

/// A scroll container wider than what it holds: a column of rows in its middle, under boxes
/// painted over it, over a box under it, maybe in a rounded holder.
struct ScrollScene {
    root: Element,
    scroller: Rc<ContainerNode>,
    at: crate::Signal<i32>,
    /// The height of the last row, after the column.
    grow: crate::Signal<i32>,
    /// What paints over or under the content and stays put while it scrolls: the boxes
    /// over it, the box under it while the container lets it show, the ring and corners of
    /// a rounded holder.
    still: Vec<Rect>,
    /// The ring of a rounded holder: opaque, drawn over all it holds, which it hides.
    covered: Vec<Rect>,
    /// What changes in the column between steps and slides.
    knobs: RowKnobs,
    /// The width of the column, and whether it clips what it holds.
    width: i32,
    clips: bool,
}

/// What changes in the rows of a `ScrollScene`.
#[derive(Clone, Copy)]
struct RowKnobs {
    /// How many words a row's text has: it wraps, and its row grows or shrinks.
    words: crate::Signal<usize>,
    /// Whether a row has a shadow.
    shadow: crate::Signal<bool>,
    /// Whether a row is wider than the column.
    wide: crate::Signal<bool>,
    /// Where a box held by a row stands from the row's left edge: in it, or out of the
    /// column on either side.
    abs_x: crate::Signal<i32>,
    /// The rows of a keyed list in the column, which come and go.
    keys: crate::Signal<Vec<u32>>,
    /// Whether a row is shown.
    shown: crate::Signal<bool>,
}

/// One random change of `knobs`, in a column `width` wide.
fn turn(knobs: RowKnobs, width: i32, random: &mut impl FnMut(u32) -> u32) {
    match random(6) {
        0 => knobs.words.set(1 + random(24) as usize),
        1 => knobs.shadow.set(!knobs.shadow.get_untracked()),
        2 => knobs.wide.set(!knobs.wide.get_untracked()),
        3 => knobs.abs_x.set([2, -20, width + 4][random(3) as usize]),
        4 => {
            let mut keys = knobs.keys.get_untracked();
            if keys.is_empty() || (keys.len() < 6 && random(2) == 0) {
                let next = keys.iter().max().map_or(0, |key| key + 1);
                keys.insert(random(keys.len() as u32 + 1) as usize, next);
            } else {
                keys.remove(random(keys.len() as u32) as usize);
            }
            knobs.keys.set(keys);
        }
        _ => knobs.shown.set(!knobs.shown.get_untracked()),
    }
}

/// Every span kept for a container shown in `el` is the one walked afresh.
fn check_inks(el: &Element, label: &str) {
    if el.hidden() { return; }
    match el {
        Element::Show(n) => check_inks(&n.inner, label),
        Element::Reactive(n) => check_inks(&n.inner.borrow(), label),
        Element::Container(c) => {
            if let Some(kept) = kept_at(c) {
                assert_eq!(kept, walk_ink(c, false), "{label}: the span kept for {:?} is not the one walked afresh", c.rect.get());
            }
            for child in c.children.borrow().iter() { check_inks(child, label); }
        }
        Element::Leaf(_) => {}
    }
}

/// The ring of `b`, `ring` wide, along its four sides.
fn ring_of(b: Rect, ring: i32) -> Vec<Rect> {
    vec![
        Rect { h: ring, ..b },
        Rect { y: b.y + b.h - ring, h: ring, ..b },
        Rect { w: ring, ..b },
        Rect { x: b.x + b.w - ring, w: ring, ..b },
    ]
}

/// The corners of `b`, `radius + ring` square: where a rounded holder with a ring cuts
/// what it holds to its arc.
fn corners_of(b: Rect, radius: i32, ring: i32) -> Vec<Rect> {
    corner_squares(b, radius + ring).to_vec()
}

/// A random `ScrollScene` in a window of `w` by `h`. The column of rows clips what it holds
/// or, as often as not, does not; rows have shadows, stick out of it, hold a box out of it,
/// or paint on hover, and the `RowKnobs` change a text, a shadow, a width, a box, a keyed list
/// and a row shown or not; after the column, the last row; under it there may be a text, or
/// a rule as wide as the container.
fn scroll_scene(random: &mut impl FnMut(u32) -> u32, (w, h): (i32, i32)) -> ScrollScene {
    let (at, grow) = (signal(0), signal(10));
    let width = 50 + random(40) as i32;
    let mut rows: Vec<Element> = (0..24u32).map(|i| {
        let body = column([]).height(8 + random(14) as i32).background(0x202020 + i * 0x010101);
        match random(7) {
            0 => body.shadow(0x000000, 0.5, random(3) as i32 * 2, 0, 2),
            1 => body.width(width + 10 + random(30) as i32),
            2 => column([body, column([]).width(10).height(4).abs_left(-16).abs_top(1).background(0x404040)]),
            3 | 4 => body.background_hover(0x505050),
            _ => body,
        }
    }).collect();
    let knobs = RowKnobs {
        words: signal(3),
        shadow: signal(false),
        wide: signal(false),
        abs_x: signal(2),
        keys: signal(vec![0, 1, 2]),
        shown: signal(true),
    };
    let RowKnobs { words, shadow, wide, abs_x, keys, shown } = knobs;
    let turned = [
        column([crate::text(move || "word ".repeat(words.get())).font_size(10)]),
        column([]).height(10).background(0x343434).bind(move |el| {
            if shadow.get() { return el.shadow(0x000000, 0.5, 2, 0, 2); }
            el.with_box(|s| s.cold_mut().borrow_mut(|c| &c.shadows).clear());
            el
        }),
        column([]).height(9).background(0x2c2c2c).width(move || if wide.get() { width + 24 } else { width - 12 }),
        column([
            column([]).height(8).background(0x262626),
            column([]).width(10).height(4).abs_left(move || abs_x.get()).abs_top(1).background(0x404040),
        ]),
        column([]).each(move || keys.get(), |key: &u32| *key, |key: &u32| {
            column([]).height(6 + (*key % 9) as i32).background(0x282828 + *key)
        }),
        column([]).height(12).background(0x303030).visible(move || shown.get()),
    ];
    for row in turned {
        let place = random(rows.len() as u32 + 1) as usize;
        rows.insert(place, row);
    }
    let list = column(rows).width(width);
    let clip = random(4);
    let list = match clip {
        0 => list.overflow_hidden(),
        1 => list.overflow_hidden().shadow(0x000000, 0.4, 3, 0, 1),
        _ => list,
    };
    // After the column: a slide moves it as it is, a layout under way does not write it.
    let last = column([]).width(width).height(move || grow.get()).background(0x2a2a2a);
    let mut held = vec![list, last];
    match random(4) {
        0 => held.push(crate::text(|| String::from("end")).font_size(10)),
        1 => held.push(column([]).height(2).background(0x303030).stretch()),
        _ => {}
    }
    let scroller = column(held).items_center().flex(1).stretch().scrollable(at).stick_to_bottom(20);
    let opaque = random(2) == 0;
    let scroller = if opaque { scroller.background(0x181818) } else { scroller };
    let mut painting = Vec::new();
    let under = column([]).width(30).height(20)
        .abs_left(random(w as u32 - 30) as i32).abs_top(random(h as u32 - 20) as i32).background(0x303030);
    if !opaque { painting.push(under.clone()); }
    let mut area = vec![under, scroller.clone()];
    let tick = || column([]).width(12).height(2).background(0x808080);
    let ticks = [tick(), tick(), tick()];
    painting.extend(ticks.iter().cloned());
    area.push(column([ticks[0].clone(), column([]).height(30), ticks[1].clone(), column([]).height(20), ticks[2].clone()])
        .width(28).abs_left(4).abs_top(16));
    for _ in 0..random(3) {
        let (ow, oh) = (8 + random(30) as i32, 6 + random(20) as i32);
        let over = column([]).width(ow).height(oh)
            .abs_left(random((w - ow) as u32) as i32).abs_top(random((h - oh) as u32) as i32).background(0x606060);
        let over = if random(2) == 0 { over.shadow(0x000000, 0.5, 4, 1, 2) } else { over };
        painting.push(over.clone());
        area.push(over);
    }
    // Over the scrollbar, which is beside any narrow band.
    let edge = column([]).width(8).height(30).abs_right(1).abs_top(random((h - 30) as u32) as i32).background(0x707070);
    painting.push(edge.clone());
    area.push(edge);
    let area = column(area).flex(1).stretch();
    let rounded = random(2) == 0;
    let holder = if rounded {
        column([area]).flex(1).stretch().radius(8).border(1, 0x333333).overflow_hidden().background(0x0b0b0c)
    } else {
        area
    };
    let root = column([holder.clone()]).background(0x101010);
    mounted(&root);
    layout::layout_root(&root, w, h, 0);
    // The first frame paints it all: what each node was painted over is known from then.
    picture(&root, window_rect());
    let Element::Container(c) = &scroller else { unreachable!() };
    let mut still: Vec<Rect> = painting.iter().map(union_rect).collect();
    let covered = if rounded { ring_of(holder.rect(), 1) } else { Vec::new() };
    if rounded {
        still.extend(&covered);
        still.extend(corners_of(holder.rect(), 8, 1));
    }
    ScrollScene { root, scroller: c.clone(), at, grow, still, covered, knobs, width, clips: clip < 2 }
}

/// After a frame of `scene` that `repainted` rects of from the root and maybe slid the
/// picture of (`moved`): what the slide moved shows nothing of what stays put, where it took
/// the picture to or from, and a column of the window that nothing reached shows what it
/// showed before the frame (`before`, from `columns`).
fn check_slide(scene: &ScrollScene, before: &[Vec<Vec<String>>], repainted: &[Rect], moved: &[(Rect, i32)], label: &str) {
    let window = window_rect();
    let bar: Vec<Rect> = scrollbar(&scene.scroller).map(|bar| bar.track).into_iter().collect();
    for &(m, dy) in moved {
        let copied = Rect { y: m.y + dy.max(0), h: m.h - dy.abs(), ..m };
        for y in copied.y..copied.y + copied.h {
            for x in copied.x..copied.x + copied.w {
                if holds_point(repainted, x, y) { continue; }
                let stays = |y: i32| holds_point(&scene.still, x, y) || holds_point(&bar, x, y);
                assert!(!stays(y) && !stays(y - dy), "{label}: ({x}, {y}) shows the slide of what stays put");
            }
        }
    }
    for (i, x) in (window.x..window.x + window.w).enumerate() {
        let column = Rect { x, w: 1, ..window };
        if repainted.iter().chain(moved.iter().map(|(m, _)| m)).any(|r| intersects(*r, column)) { continue; }
        let after: Vec<Vec<String>> = uncovered_regions(column, scene.covered.iter().copied()).into_iter().map(|piece| picture(&scene.root, piece)).collect();
        assert_eq!(before[i], after, "{label}: column {x} was left as it was, and painting it again shows something else");
    }
}

#[test]
fn a_step_or_a_slide_that_moves_only_the_columns_of_the_content_shows_what_painting_all_again_shows() {
    let (w, h) = (200, 120);
    let mut random = lcg(0x6A09_E667);
    let _rec = TestRecorder::new(w, h);
    HAS_FIXED_BACKGROUNDS.set(false);
    HAS_BACKDROPS.set(false);
    let (mut narrow, mut whole, mut slid, mut narrow_slides, mut spread_narrow, mut turns) = (0, 0, 0, 0, 0, 0);
    for round in 0..24 {
        forget_plans();
        forget_inks();
        clear_hover();
        let scene = scroll_scene(&mut random, (w, h));
        let c = &scene.scroller;
        let mut pointer = None;
        for step in 0..40 {
            let label = format!("round {round}, step {step}");
            if random(5) == 0 {
                pointer = if random(4) == 0 { None } else { Some((random(w as u32) as i32, random(h as u32) as i32)) };
                hover_at(&scene.root, pointer);
            }
            if random(6) == 0 {
                // The last row changes its height while the list follows its end: a slide.
                put_offset(c, scene.at, c.scroll_max.get());
                hover_at(&scene.root, pointer);
                let before = columns(&scene.root, &scene.covered);
                take_scroll_logs();
                scene.grow.set(4 + random(30) as i32);
                let (dmg, _) = damaged_frame(&scene.root, w, h);
                crate::render::record::take_shown();
                let (moved, ..) = take_scroll_logs();
                check_slide(&scene, &before, &dmg.rects, &moved, &label);
                if !moved.is_empty() {
                    slid += 1;
                    let r = c.rect.get().intersect(window_rect());
                    if moved.iter().any(|(m, _)| m.w as i64 * 8 < r.w as i64 * 7) { narrow_slides += 1; }
                }
                hover_at(&scene.root, pointer);
                check_inks(&scene.root, &label);
                continue;
            }
            if random(4) == 0 {
                // Something in the column changes: a frame lays it out, and may slide it.
                hover_at(&scene.root, pointer);
                let before = columns(&scene.root, &scene.covered);
                take_scroll_logs();
                turn(scene.knobs, scene.width, &mut random);
                let (dmg, _) = damaged_frame(&scene.root, w, h);
                crate::render::record::take_shown();
                let (moved, ..) = take_scroll_logs();
                check_slide(&scene, &before, &dmg.rects, &moved, &label);
                hover_at(&scene.root, pointer);
                check_inks(&scene.root, &label);
                turns += 1;
                continue;
            }
            let by = random(61) as i32 - 30;
            let Some(stepped) = wheel_step(&scene.root, c, scene.at, by, pointer) else { continue };
            if stepped.band == stepped.r {
                whole += 1;
            } else {
                narrow += 1;
                if !scene.clips { spread_narrow += 1; }
            }
            check_step(&scene.root, c, scene.at, &stepped, &scene.still, &scene.covered, &label);
            check_inks(&scene.root, &label);
        }
    }
    assert!(narrow >= 100, "{narrow} steps moved a narrow band");
    assert!(spread_narrow >= 30, "{spread_narrow} steps over a column that does not clip moved a narrow band");
    assert!(whole >= 20, "{whole} steps moved the whole width");
    assert!(slid >= 10, "{slid} frames slid");
    assert!(narrow_slides >= 3, "{narrow_slides} frames slid a narrow band");
    assert!(turns >= 100, "{turns} changes in the column");
}

/// A list 200 by `h` whose edges fade, over rows that fill it.
fn fading_list(h: i32, fade: crate::EdgeFade) -> (Element, Rc<ContainerNode>, crate::Signal<i32>) {
    HAS_FIXED_BACKGROUNDS.set(false);
    HAS_BACKDROPS.set(false);
    clear_hover();
    let at = signal(0);
    let rows: Vec<Element> = (0..40u32).map(|i| column([]).height(14).stretch().background(0x202020 + i)).collect();
    let list = column(rows).flex(1).stretch().scrollable(at).scrollbar_visible(false).fade_edges(fade);
    let root = column([list.clone()]).background(0x101010);
    forget_plans();
    forget_inks();
    mounted(&root);
    layout::layout_root(&root, 200, h, 0);
    picture(&root, window_rect());
    let Element::Container(c) = &list else { unreachable!() };
    (root, c.clone(), at)
}

fn ramp(tree: &Element, r: Rect) -> Vec<(crate::render::Rect, f32)> {
    win::push_clip(r);
    paint_clip(tree, 0x101010, DEFAULT_FG, false, Some(r));
    win::pop_clip();
    crate::render::record::take_images()
}

#[test]
fn an_edge_fade_is_the_same_whatever_part_is_drawn_again() {
    let _rec = TestRecorder::new(200, 120);
    let (root, c, at) = fading_list(120, crate::EdgeFade::scroll(20));
    // At the top nothing is scrolled out: only the bottom fades, to nothing at the edge.
    let whole = ramp(&root, window_rect());
    assert_eq!(whole.len(), 20);
    for (i, (dst, alpha)) in whole.iter().enumerate() {
        assert_eq!((dst.x, dst.y, dst.w, dst.h), (0.0, 100.0 + i as f32, 200.0, 1.0));
        assert!((alpha - (20.0 - i as f32 - 0.5) / 20.0).abs() < 1e-6);
    }
    // A part of it: the same lines at the same alpha, cut to the part.
    let part = ramp(&root, Rect { x: 30, y: 90, w: 40, h: 15 });
    assert_eq!(part.len(), 5);
    for ((dst, alpha), (line, full)) in part.iter().zip(&whole) {
        assert_eq!((dst.x, dst.y, dst.w), (30.0, line.y, 40.0));
        assert_eq!(alpha, full);
    }
    // Clear of it nothing is drawn apart.
    assert!(ramp(&root, Rect { x: 0, y: 30, w: 200, h: 60 }).is_empty());
    // 5 px down the top fades over 5 px; at the end only the top does, over all 20.
    put_offset(&c, at, 5);
    assert_eq!(fades(&c), [5, 0, 20, 0]);
    put_offset(&c, at, c.scroll_max.get());
    assert_eq!(fades(&c), [20, 0, 0, 0]);
    let (_, c, at) = fading_list(120, crate::EdgeFade::scroll(20).whole());
    assert_eq!(fades(&c), [0, 0, 20, 0]);
    put_offset(&c, at, 1);
    assert_eq!(fades(&c), [20, 0, 20, 0]);
    // Sides that cross multiply, and fades that meet in the middle leave no line twice.
    let (root, c, _) = fading_list(120, crate::EdgeFade { top: 10, left: 6, ..Default::default() });
    let crossed = ramp(&root, Rect { x: 0, y: 0, w: 6, h: 10 });
    assert_eq!(crossed.iter().filter(|(dst, _)| dst.w == 1.0 && dst.h == 10.0).count(), 6);
    assert_eq!(crossed.iter().filter(|(dst, _)| dst.h == 1.0 && dst.w == 6.0).count(), 10);
    assert_eq!(unfaded(&c), Rect { x: 6, y: 10, w: 194, h: 110 });
    let (root, _, _) = fading_list(120, crate::EdgeFade { top: 100, bottom: 100, ..Default::default() });
    let met = ramp(&root, window_rect());
    assert_eq!(met.len(), 120);
    assert!((met[60].1 - 60.5 / 100.0 * 59.5 / 100.0).abs() < 1e-6);
}

#[test]
fn an_edge_fade_follows_its_curve() {
    let fade = crate::EdgeFade::top(10).curve(&[(0.0, 0.0), (0.5, 0.2), (1.0, 1.0)]);
    assert!((fade.alpha(0, 10) - 0.02).abs() < 1e-6);
    assert!((fade.alpha(5, 10) - 0.28).abs() < 1e-6);
    assert_eq!(fade.alpha(10, 10), 1.0);
    assert_eq!(fade.alpha(0, 0), 1.0);
}

#[test]
fn a_wheel_step_leaves_no_moved_picture_in_a_fade() {
    let _rec = TestRecorder::new(200, 240);
    let (root, c, at) = fading_list(240, crate::EdgeFade::scroll(20));
    let strips = fade_strips(&c);
    assert_eq!(strips, [Rect { x: 0, y: 0, w: 200, h: 20 }, Rect { x: 0, y: 220, w: 200, h: 20 }]);
    let end = c.scroll_max.get();
    for by in [3, 9, 20, -7, -25, end, -4, -13] {
        let s = wheel_step(&root, &c, at, by, None);
        if by.abs() < 60 {
            check_step(&root, &c, at, &s.expect("the step moves the picture"), &strips, &[], &format!("a step of {by}"));
        }
    }
    // One faded holder over a scroll container that does not fade itself.
    let at = signal(0);
    let rows: Vec<Element> = (0..40u32).map(|i| column([]).height(14).stretch().background(0x202020 + i)).collect();
    let list = column(rows).flex(1).stretch().scrollable(at).scrollbar_visible(false);
    let holder = column([list.clone()]).flex(1).stretch().fade_edges(crate::EdgeFade::bottom(16));
    let root = column([holder]).background(0x101010);
    forget_plans();
    forget_inks();
    mounted(&root);
    layout::layout_root(&root, 200, 240, 0);
    picture(&root, window_rect());
    let Element::Container(c) = &list else { unreachable!() };
    let s = wheel_step(&root, c, at, 12, None).expect("the step moves the picture");
    check_step(&root, c, at, &s, &[Rect { x: 0, y: 224, w: 200, h: 16 }], &[], "under a faded holder");
}

#[test]
fn something_opaque_hides_nothing_where_it_fades() {
    let _rec = TestRecorder::new(200, 120);
    let card = column([]).height(120).stretch().background(0x333333);
    let faded = column([card]).flex(1).stretch().fade_edges(crate::EdgeFade::top(20));
    let root = column([faded.clone()]).background(0x101010);
    mounted(&root);
    layout::layout_root(&root, 200, 120, 0);
    let (strip, clear) = (Rect { x: 0, y: 0, w: 200, h: 30 }, Rect { x: 0, y: 20, w: 200, h: 30 });
    let cover = |r: Rect| find_opaque_cover(&root, r, window_rect(), 0x101010, DEFAULT_FG, false, false).is_some();
    assert!(cover(clear) && !cover(strip));
    assert!(opaque_descendant_covers(&faded, clear, window_rect(), false));
    assert!(!opaque_descendant_covers(&faded, strip, window_rect(), false));
    let mut found = Vec::new();
    opaque_covers(&faded, false, window_rect(), window_rect(), &mut false, false, &mut found);
    assert_eq!(found, [Rect { x: 0, y: 20, w: 200, h: 100 }]);
}

#[test]
fn a_focused_box_keeps_the_focus_until_a_modal_covers_it() {
    let _rec = TestRecorder::new(200, 120);
    let (_, open) = (clear_hover(), signal(false));
    let row = column([]).height(20).focusable("row");
    let modal = column([]).abs_left(0).abs_top(0).width(200).height(120).modal(true).visible(move || open.get());
    let root = column([row, modal]).background(0x101010);
    mounted(&root);
    layout::layout_root(&root, 200, 120, 0);
    for linked in [false, true] {
        FULL.set(!linked);
        assert!(focus_in_modal_walk(&root, "row"));
        assert!(focus_over_modals(&root, "row"));
        assert!(!focus_over_modals(&root, "gone"));
    }
    open.set(true);
    update_node(&root, &mut damage::Damage::new(), &mut false, &mut Vec::new(), &mut Vec::new(), true);
    assert!(!focus_over_modals(&root, "row"));
}

/// What `update_frame` does to the focus after a pass.
fn settled(tree: &Element) -> Option<String> {
    let mut shown = Vec::new();
    update_node(tree, &mut damage::Damage::new(), &mut false, &mut shown, &mut Vec::new(), false);
    settle_focus(tree, STRUCTURE.replace(false) || !shown.is_empty());
    element::focus_key()
}

#[test]
fn a_modal_takes_the_focus_over_and_gives_it_back_when_it_closes() {
    let (open, shown, keeps) = (signal(false), signal(false), signal(false));
    let field = crate::input("modal-field", String::new(), "");
    let dialog = column([field, crate::label("ok").focusable("modal-ok")]).modal(move || open.get()).visible(move || shown.get());
    let other = column([]).modal(move || keeps.get()).restore_focus(false);
    let tree = column([crate::label("opener").focusable("opener"), crate::label("next").focusable("next"), dialog, other]);
    mounted(&tree);
    layout_tree(&tree, 200, 200);
    element::focus("opener");
    assert_eq!(settled(&tree).as_deref(), Some("opener"));

    // The opener asks for the field while it is not shown yet: the field waits, then has it.
    open.set(true);
    element::focus("modal-field");
    assert_eq!(settled(&tree), None);
    shown.set(true);
    assert_eq!(settled(&tree).as_deref(), Some("modal-field"));
    // Tab goes round in the dialog, and what is behind it does not take the focus.
    for key in ["modal-ok", "modal-field"] {
        assert!(focus_next_in(&tree, false));
        assert_eq!(settled(&tree).as_deref(), Some(key));
    }
    element::focus("next");
    assert_eq!(settled(&tree).as_deref(), Some("modal-field"));
    // It is closed while it still fades out.
    open.set(false);
    assert_eq!(settled(&tree).as_deref(), Some("opener"));
    shown.set(false);
    assert_eq!(settled(&tree).as_deref(), Some("opener"));

    // The app that closes it may have put the focus elsewhere.
    open.set(true);
    shown.set(true);
    element::focus("modal-ok");
    assert_eq!(settled(&tree).as_deref(), Some("modal-ok"));
    open.set(false);
    element::focus("next");
    assert_eq!(settled(&tree).as_deref(), Some("next"));

    // One told not to gives nothing back.
    shown.set(false);
    keeps.set(true);
    assert_eq!(settled(&tree), None);
    keeps.set(false);
    assert_eq!(settled(&tree), None);
}

#[test]
fn a_modal_that_opens_as_another_closes_gives_back_what_that_one_took() {
    let step = signal(0);
    let at = |n: i32, key: &'static str| column([crate::label(key).focusable(key)]).modal(move || step.get() == n).visible(move || step.get() == n);
    let tree = column([crate::label("opener").focusable("opener"), at(1, "first"), at(2, "second")]);
    mounted(&tree);
    element::focus("opener");
    settled(&tree);
    for (n, key) in [(1, "first"), (2, "second")] {
        step.set(n);
        element::focus(key);
        assert_eq!(settled(&tree).as_deref(), Some(key));
    }
    step.set(0);
    assert_eq!(settled(&tree).as_deref(), Some("opener"));
    element::blur();
    assert_eq!(settled(&tree), None);
}

#[test]
fn focus_goes_nowhere_later_once_it_was_moved() {
    let shown = signal(false);
    let tree = column([crate::label("late").focusable("late").visible(move || shown.get()), crate::label("now").focusable("now")]);
    mounted(&tree);
    element::focus("late");
    assert_eq!(settled(&tree), None);
    element::focus("now");
    shown.set(true);
    assert_eq!(settled(&tree).as_deref(), Some("now"));
    element::focus("never");
    assert_eq!(settled(&tree), None);
    WAITING_FOCUS.with(|waiting| {
        if let Some(w) = waiting.borrow_mut().as_mut() { w.since -= FOCUS_WAIT; }
    });
    assert_eq!(settled(&tree), None);
    assert!(WAITING_FOCUS.take().is_none(), "it stops waiting");
}

#[test]
fn a_press_on_a_modal_does_not_reach_what_is_behind_it() {
    let (open, hits) = (signal(true), signal(0));
    let behind = column([]).size(100).abs_left(0).abs_top(0).on_click(move || hits.set(hits.get() + 1));
    let tree = column([behind, column([]).size(100).abs_left(0).abs_top(0).modal(move || open.get())]);
    mounted(&tree);
    layout_tree(&tree, 100, 100);
    assert!(click_at(&tree, 50, 50));
    assert_eq!(hits.get(), 0);
    open.set(false);
    pass(&tree, false);
    assert!(click_at(&tree, 50, 50));
    assert_eq!(hits.get(), 1);
}

#[test]
fn a_rounded_box_that_grows_repaints_its_old_bottom_corners() {
    let _rec = TestRecorder::new(200, 120);
    clear_hover();
    let tall = signal(40);
    let card = column([]).width(100).height(move || tall.get()).radius(12).border(1, 0x444444).background(0x202020);
    let root = column([card]).background(0x101010);
    mounted(&root);
    layout::layout_root(&root, 200, 120, 0);
    tall.set(60);
    update_node(&root, &mut damage::Damage::new(), &mut false, &mut Vec::new(), &mut Vec::new(), true);
    let mut dmg = damage::Damage::new();
    layout_noting(&root, 200, 120, 0, Vec::new(), &mut dmg, None);
    assert!(dmg.rects.iter().any(|r| r.covers(Rect { x: 0, y: 28, w: 100, h: 32 })), "{:?}", dmg.rects);
}

#[test]
fn content_that_grows_below_the_view_repaints_the_fade() {
    let _rec = TestRecorder::new(200, 120);
    clear_hover();
    let (at, more) = (signal(0), signal(0));
    let rows = [column([]).height(120).stretch().background(0x202020), column([]).height(move || more.get()).stretch().background(0x303030)];
    let list = column(rows).flex(1).stretch().scrollable(at).scrollbar_visible(false).fade_edges(crate::EdgeFade::scroll(20));
    let root = column([list.clone()]).background(0x101010);
    mounted(&root);
    layout::layout_root(&root, 200, 120, 0);
    assert_eq!(fades_of(&list), [0; 4], "nothing is past the bottom");
    more.set(50);
    update_node(&root, &mut damage::Damage::new(), &mut false, &mut Vec::new(), &mut Vec::new(), true);
    let mut dmg = damage::Damage::new();
    layout_noting(&root, 200, 120, 0, Vec::new(), &mut dmg, None);
    assert_eq!(fades_of(&list), [0, 0, 20, 0]);
    assert!(dmg.rects.iter().any(|r| r.covers(Rect { x: 0, y: 100, w: 200, h: 20 })), "{:?}", dmg.rects);
}

#[test]
fn a_wheel_step_moves_only_the_columns_its_content_paints_in() {
    let (w, h) = (200, 120);
    let _rec = TestRecorder::new(w, h);
    HAS_FIXED_BACKGROUNDS.set(false);
    HAS_BACKDROPS.set(false);
    clear_hover();
    // Rows in a column 60 wide in the middle of a container 200 wide, and a rail of ticks
    // painted over its left edge, far outside that column. With `out`, one row holds a box
    // 30 px left of the column.
    let build = |clips: bool, out: bool| {
        let at = signal(0);
        let mut rows: Vec<Element> = (0..40u32).map(|i| column([]).height(14).background(0x202020 + i)).collect();
        if out {
            let body = column([]).height(14).background(0x2a2a2a);
            rows[3] = column([body, column([]).width(10).height(4).abs_left(-30).abs_top(2).background(0x404040)]);
        }
        let list = column(rows).width(60);
        let list = if clips { list.overflow_hidden() } else { list };
        let scroller = column([list]).items_center().flex(1).stretch().scrollable(at);
        let tick = || column([]).width(12).height(2).background(0x808080);
        let ticks = vec![tick(), tick()];
        let rail = column([ticks[0].clone(), column([]).height(40), ticks[1].clone()]).width(28).abs_left(4).abs_top(16);
        let root = column([column([scroller.clone(), rail]).flex(1).stretch()]).background(0x101010);
        forget_plans();
        forget_inks();
        mounted(&root);
        layout::layout_root(&root, w, h, 0);
        picture(&root, window_rect());
        let Element::Container(c) = &scroller else { unreachable!() };
        let still: Vec<Rect> = ticks.iter().map(union_rect).collect();
        (root, c.clone(), still, at)
    };
    let area = |rects: &[(Rect, i32)]| rects.iter().map(|(m, _)| m.w as i64 * m.h as i64).sum::<i64>();

    // The column cuts what it holds to its rect: only its columns move, and the rail is
    // neither drawn again nor handed over.
    let (root, c, ticks, at) = build(true, false);
    let r = c.rect.get().intersect(window_rect());
    let column_rect = c.children.borrow()[0].rect();
    let s = wheel_step(&root, &c, at, 20, None).expect("the step moves the picture");
    assert_ne!(s.band, s.r, "the band is the column, not the container");
    assert!(s.moved.iter().all(|(m, _)| m.x >= column_rect.x - 1 && m.x + m.w <= column_rect.x + column_rect.w + 1), "{:?}", s.moved);
    assert!(area(&s.moved[..]) * 2 < r.w as i64 * r.h as i64, "{} px moved of {}", area(&s.moved[..]), r.w * r.h);
    for tick in &ticks {
        assert!(s.whole.iter().chain(&s.alone).all(|d| !intersects(*d, *tick)), "the rail is drawn again: {:?}", s.whole);
        assert!(s.handed[0].iter().all(|d| !intersects(*d, *tick)), "the rail is handed over: {:?}", s.handed);
    }
    check_step(&root, &c, at, &s, &ticks, &[], "a column that clips");

    // The chat timeline: a column that does not clip, which may have what it holds paint
    // anywhere. What it paints across is kept (`kept_ink`): only its columns move, and the
    // rail is neither drawn again nor handed over.
    let (root, c, ticks, at) = build(false, false);
    let r = c.rect.get().intersect(window_rect());
    let column_rect = c.children.borrow()[0].rect();
    let s = wheel_step(&root, &c, at, 20, None).expect("the step moves the picture");
    assert_ne!(s.band, s.r, "the band is the column, not the container");
    assert!(s.moved.iter().all(|(m, _)| m.x >= column_rect.x - 1 && m.x + m.w <= column_rect.x + column_rect.w + 1), "{:?}", s.moved);
    assert!(area(&s.moved[..]) * 2 < r.w as i64 * r.h as i64, "{} px moved of {}", area(&s.moved[..]), r.w * r.h);
    for tick in &ticks {
        assert!(s.whole.iter().chain(&s.alone).all(|d| !intersects(*d, *tick)), "the rail is drawn again: {:?}", s.whole);
        assert!(s.handed[0].iter().all(|d| !intersects(*d, *tick)), "the rail is handed over: {:?}", s.handed);
    }
    check_step(&root, &c, at, &s, &ticks, &[], "a column that does not clip");
    check_inks(&root, "a column that does not clip");

    // What a row paints out of the column moves with it, wherever the row is: the band
    // reaches the box, and stops short of the rail.
    let (root, c, ticks, at) = build(false, true);
    let column_rect = c.children.borrow()[0].rect();
    let s = wheel_step(&root, &c, at, 20, None).expect("the step moves the picture");
    assert_ne!(s.band, s.r, "the band is the column and the box, not the container");
    assert!(s.band.x <= column_rect.x - 30 && s.band.x + s.band.w <= column_rect.x + column_rect.w + 1, "{:?}", s.band);
    for tick in &ticks {
        assert!(s.whole.iter().chain(&s.alone).all(|d| !intersects(*d, *tick)), "the rail is drawn again: {:?}", s.whole);
        assert!(s.handed[0].iter().all(|d| !intersects(*d, *tick)), "the rail is handed over: {:?}", s.handed);
    }
    check_step(&root, &c, at, &s, &ticks, &[], "a row with a box out of the column");
    check_inks(&root, "a row with a box out of the column");
}

#[test]
fn after_a_change_under_one_row_a_step_walks_only_that_row_again() {
    let (w, h) = (200, 120);
    let _rec = TestRecorder::new(w, h);
    HAS_FIXED_BACKGROUNDS.set(false);
    HAS_BACKDROPS.set(false);
    clear_hover();
    forget_plans();
    forget_inks();
    // The chat timeline: rows of text in a column that does not clip, in the middle of a
    // container much wider, with a rail over its left edge.
    let at = signal(0);
    let words: Vec<crate::Signal<usize>> = (0..30).map(|_| signal(2)).collect();
    let rows: Vec<Element> = words.iter()
        .map(|&count| column([crate::text(move || "word ".repeat(count.get())).font_size(10)]).background(0x202020))
        .collect();
    let list = column(rows.clone()).width(60);
    let scroller = column([list.clone()]).items_center().flex(1).stretch().scrollable(at);
    let tick = || column([]).width(12).height(2).background(0x808080);
    let rail = column([tick(), column([]).height(40), tick()]).width(28).abs_left(4).abs_top(16);
    let root = column([column([scroller.clone(), rail]).flex(1).stretch()]).background(0x101010);
    mounted(&root);
    layout::layout_root(&root, w, h, 0);
    picture(&root, window_rect());
    let Element::Container(c) = &scroller else { unreachable!() };
    INK_WALKS.with(RefCell::take);

    // The first step walks the column and every row in it, in view or not.
    let s = wheel_step(&root, c, at, 20, None).expect("the step moves the picture");
    assert_ne!(s.band, s.r, "the band is the column, not the container");
    assert_eq!(INK_WALKS.with(RefCell::take).len(), 1 + rows.len());
    check_inks(&root, "the first step");

    // Nothing changed: the next step walks nothing.
    wheel_step(&root, c, at, 20, None).expect("the step moves the picture");
    assert!(INK_WALKS.with(RefCell::take).is_empty());

    // One row's text grows and wraps: a frame lays it out, and the step after it walks that
    // row and the column holding it, which takes what is kept for every other row.
    words[4].set(9);
    damaged_frame(&root, w, h);
    crate::render::record::take_shown();
    take_scroll_logs();
    INK_WALKS.with(RefCell::take);
    let s = wheel_step(&root, c, at, 20, None).expect("the step moves the picture");
    assert_ne!(s.band, s.r, "the band is the column, not the container");
    let mut walked = INK_WALKS.with(RefCell::take);
    walked.sort_unstable();
    let mut expected = vec![id_of(&list), id_of(&rows[4])];
    expected.sort_unstable();
    assert_eq!(walked, expected);
    check_inks(&root, "a row's text grew");
}