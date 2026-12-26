use super::*;
use super::focus::INPUT_STATES;
use super::input::{caret_scroll_for, char_to_byte, line_for, InputWrap, InputWrapKey};
use super::text::{ALL_LINES, WRAP_MEASURES};
use crate::leaf::{PointerResult, UpdateCtx};
use crate::signal::{signal, tracked, Signal};


#[test]
fn whether_a_wrapped_text_is_wider_than_its_box_is_read_off_its_wrap_as_measuring_it_answers() {
    let el = text(String::new).font_size(10).padding_x(3).white_space(WhiteSpace::Normal);
    let pieces = ["a", "bb", "ccc", "dddd", " ", "  ", "\t", "\n", "\u{e9}", "word", "longerword"];
    let mut state = 0x2545_F491_4F6C_DD1Du64;
    let mut next = move |n: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % n
    };
    let mut unmeasured = 0;
    for _ in 0..3000 {
        let value: String = (0..next(30)).map(|_| pieces[next(pieces.len() as u64) as usize]).collect();
        let outer = 1 + next(200) as i32;
        el.with_leaf::<TextNode, _>(|box_, node| {
            *node.value.borrow_mut() = value.clone();
            node.restyled();
            node.natural_height(box_, outer);
            for strict in [false, true] {
                node.natural_width_cache.set(None);
                let natural = node.measure(&value).0 + box_.pad_h() + box_.scrollbar_gutter.get();
                let measured = if strict { natural > outer } else { natural >= outer };
                assert_eq!(node.wider(box_, outer, strict), measured, "{value:?} in {outer}, strict {strict}");
                if node.natural_width_cache.get().is_none() {
                    unmeasured += 1;
                }
            }
        });
    }
    assert!(unmeasured >= 500, "answered without measuring {unmeasured} times");
}

#[test]
fn one_line_scroll_follows_the_caret_like_a_browser() {
    // Pasting a long value puts the caret (and the text end) at the right edge.
    assert_eq!(caret_scroll_for(0, 500, 500, 100), 401);
    // Moving left inside the visible window keeps the scroll.
    assert_eq!(caret_scroll_for(401, 450, 500, 100), 401);
    // Home scrolls back to the start; past the left edge scrolls just enough.
    assert_eq!(caret_scroll_for(401, 0, 500, 100), 0);
    assert_eq!(caret_scroll_for(401, 300, 500, 100), 300);
    // Deleting text never leaves empty space after it.
    assert_eq!(caret_scroll_for(401, 120, 120, 100), 21);
    assert_eq!(caret_scroll_for(50, 40, 60, 100), 0);
}

fn refresh(el: &Element) {
    if let Element::Reactive(n) = el {
        if n.version.get() != n.rendered.get() {
            let next = tracked(&n.listener, || (n.run.borrow_mut())());
            *n.inner.borrow_mut() = next;
            n.rendered.set(n.version.get());
        }
        refresh(&n.inner.borrow());
    } else if let Element::Container(c) = el {
        for child in c.children.borrow().iter() {
            refresh(child);
        }
    }
}

#[test]
fn scroll_into_view_moves_the_nearest_scroller() {
    let offset = signal(0);
    let target = canvas(10, 30, |_| {});
    let root = column([canvas(10, 200, |_| {}), target.clone(), canvas(10, 200, |_| {})])
        .width(100)
        .height(100)
        .scrollable(offset);
    relayout_tree(&root, 100, 100);
    let to = |to: ScrollTo, margin: i32| {
        assert!(target.scroll_into_view_within(&root, to, margin));
        relayout_tree(&root, 100, 100);
        offset.get_untracked()
    };
    assert_eq!(to(ScrollTo::Nearest, 0), 130, "from above, its bottom at the bottom");
    assert_eq!(to(ScrollTo::Start, 0), 200);
    assert_eq!(to(ScrollTo::Nearest, 0), 200, "in view: it stays");
    assert_eq!(to(ScrollTo::Nearest, 8), 192);
    assert_eq!(to(ScrollTo::Center, 0), 165);
    offset.set(300);
    relayout_tree(&root, 100, 100);
    assert_eq!(to(ScrollTo::Nearest, 0), 200, "from below, its top at the top");
    assert!(!canvas(1, 1, |_| {}).scroll_into_view_within(&root, ScrollTo::Start, 0));
}

#[test]
fn the_nearest_scroll_leaves_what_fills_the_view_alone() {
    let offset = signal(60);
    let tall = canvas(10, 300, |_| {});
    let root = column([canvas(10, 50, |_| {}), tall.clone(), canvas(10, 200, |_| {})])
        .width(100)
        .height(100)
        .scrollable(offset);
    for (from, to) in [(60, 60), (250, 250), (10, 50), (300, 250)] {
        offset.set(from);
        relayout_tree(&root, 100, 100);
        assert!(tall.scroll_into_view_within(&root, ScrollTo::Nearest, 0));
        assert_eq!(offset.get_untracked(), to, "from {from}");
    }
}

#[test]
fn static_labels_have_no_reactive_allocations() {
    label("Settings")
        .with_leaf::<TextNode, _>(|_, node| {
            assert_eq!(&*node.value.borrow(), "Settings");
            assert!(node.listener.is_none());
            assert!(node.run.borrow().is_none());
        })
        .unwrap();
}

#[test]
fn enter_newline_breaks_the_line_and_ctrl_enter_submits() {
    let sent = Rc::new(Cell::new(0));
    let s = sent.clone();
    let el = input("enter-newline", "", "").multiline(true).enter_newline(true).on_submit(move || s.set(s.get() + 1));
    el.with_leaf::<InputNode, _>(|_, node| {
        node.handle_char('a');
        assert!(node.handle_key(0x0D, false, false));
        assert_eq!(&*node.value.borrow(), "a\n");
        assert!(node.handle_key(0x0D, true, false));
        assert_eq!(&*node.value.borrow(), "a\n");
    })
    .unwrap();
    assert_eq!(sent.get(), 1);
    let el = input("enter-newline-none", "", "").multiline(true).enter_newline(true);
    assert!(!el.with_leaf::<InputNode, _>(|_, node| node.handle_key(0x0D, true, false)).unwrap());
}

#[test]
fn the_grip_drags_the_height_of_an_input_within_its_least_and_most() {
    let el = input("grip", "one\ntwo", "").multiline(true).auto_height(60, 200).resizable();
    crate::layout::layout_root(&column([el.clone()]), 300, 400, 0);
    assert_eq!(el.rect().h, 60);
    let Element::Leaf(leaf) = &el else { unreachable!() };
    let drag = |from: i32, to: i32| {
        let x = el.rect().w - 4;
        assert_eq!(leaf.state.hover_cursor(&leaf.box_, x, from), Some(Cursor::NsResize));
        assert_eq!(leaf.state.pointer_down(&leaf.box_, x, from, false), PointerResult::Drag);
        leaf.state.pointer_drag(&leaf.box_, x, to);
        leaf.state.pointer_up(&leaf.box_);
        el.with_leaf::<InputNode, _>(|box_, node| node.layout_height_for(box_, 300, None)).unwrap()
    };
    assert_eq!(drag(55, 95), 100);
    assert!(!focused("grip"));
    assert_eq!(drag(55, 900), 200);
    assert_eq!(drag(55, 2), 60);
    // Away from the corner a press puts the caret there.
    assert_eq!(leaf.state.hover_cursor(&leaf.box_, 10, 10), Some(Cursor::Text));
}

#[test]
fn the_caret_rect_is_on_the_line_the_caret_is_on() {
    let el = input("caret-rect", "one\ntwo", "").multiline(true).padding_x(5).padding_y(3).height(80);
    crate::layout::layout_root(&el, 300, 400, 0);
    el.with_leaf::<InputNode, _>(|box_, node| {
        node.caret.set(0);
        let first = node.caret_rect(box_);
        node.caret.set(5);
        let second = node.caret_rect(box_);
        assert_eq!((first.x, first.y), (5, 3));
        assert_eq!(second.y, first.y + first.h);
        assert!(second.x > first.x);
    })
    .unwrap();
}

#[test]
fn a_disabled_input_takes_no_typing_or_focus() {
    let off = signal(true);
    // `refresh` reruns a `bind`, not a property closure.
    let el = input("disabled-input", "", "").bind(move |el| el.disabled(off.get()));
    el.with_leaf::<InputNode, _>(|_, node| {
        assert!(!node.handle_char('x'));
        assert!(!node.handle_key(0x08, false, false));
    })
    .unwrap();
    assert!(crate::engine::focus_key_of(&el.target()).is_none());
    off.set(false);
    refresh(&el);
    assert!(crate::engine::focus_key_of(&el.target()).is_some());
    el.with_leaf::<InputNode, _>(|_, node| {
        assert!(node.handle_char('x'));
        assert_eq!(&*node.value.borrow(), "x");
    })
    .unwrap();
}

#[test]
fn property_binding_retains_input_edits_and_forwards_properties() {
    let color = signal(0x123456);
    let el = input("property-binding", "", "")
        .bind(move |el| el.color(color.get()))
        .width(200);
    let id_before = crate::engine::id_of(&el.target());
    el.with_leaf::<InputNode, _>(|_, node| node.handle_char('x')).unwrap();
    color.set(0xabcdef);
    refresh(&el);
    assert_eq!(id_before, crate::engine::id_of(&el.target()));
    el.with_leaf::<InputNode, _>(|box_, node| {
        assert_eq!(box_.w.get(), Some(200));
        assert_eq!(box_.fg.get(), Some(0xabcdef));
        assert_eq!(&*node.value.borrow(), "x");
        assert!(node.handle_key(0x5A, true, false));
        assert_eq!(&*node.value.borrow(), "");
    })
    .unwrap();
}

#[test]
fn keyed_children_keep_edits_on_reorder_and_rebuild_only_changed_items() {
    let items = signal(vec![(1, "one"), (2, "two")]);
    let builds = Rc::new(Cell::new(0));
    let count = builds.clone();
    let el = column([])
        .each(
            move || items.get(),
            |item| item.0,
            move |item| {
                count.set(count.get() + 1);
                input(&format!("keyed-{}", item.0), item.1, "")
            },
        )
        .padding(12);
    let Element::Container(c) = el.target() else {
        panic!()
    };
    let first = c.children.borrow()[0].clone();
    let first_id = crate::engine::id_of(&first.target());
    first.with_leaf::<InputNode, _>(|_, node| node.handle_char('x')).unwrap();
    items.set(vec![(2, "two"), (1, "one"), (3, "three")]);
    refresh(&el);
    assert_eq!(builds.get(), 3);
    assert_eq!(
        crate::engine::id_of(&c.children.borrow()[1]),
        crate::engine::id_of(&first)
    );
    first
        .with_leaf::<InputNode, _>(|_, node| assert_eq!(&*node.value.borrow(), "xone"))
        .unwrap();
    assert_eq!(c.pad_x.get(), 12);

    items.set(vec![(2, "changed"), (1, "one")]);
    refresh(&el);
    assert_eq!(builds.get(), 4);
    assert_eq!(first_id, crate::engine::id_of(&c.children.borrow()[1].target()));
    c.children.borrow()[0]
        .with_leaf::<InputNode, _>(|_, changed| assert_eq!(&*changed.value.borrow(), "changed"))
        .unwrap();
}

#[test]
fn a_keyed_list_with_the_same_keys_touches_only_the_row_whose_item_changed() {
    let items = signal(vec![(1, "one"), (2, "two"), (3, "three")]);
    let built = Rc::new(RefCell::new(Vec::new()));
    let log = built.clone();
    let el = column([]).each(move || items.get(), |item| item.0, move |item| {
        log.borrow_mut().push(item.0);
        label(item.1)
    });
    let Element::Container(c) = el.target() else { panic!() };
    let ids = || c.children.borrow().iter().map(crate::engine::id_of).collect::<Vec<_>>();
    let before = ids();
    c.layout_key.set(Some(LayoutKey { width: 1, height: None, parent_bg: 0, scroll: 0 }));
    built.borrow_mut().clear();

    items.set(vec![(1, "one"), (2, "TWO"), (3, "three")]);
    refresh(&el);
    assert_eq!(*built.borrow(), [2]);
    assert_eq!(ids(), before);
    assert!(c.layout_key.get().is_some(), "the list is the one it was: only the row's own layout is stale");

    // A row gone: the others are found again by key, not built again.
    items.set(vec![(1, "one"), (3, "three")]);
    refresh(&el);
    assert_eq!(*built.borrow(), [2]);
    assert_eq!(ids(), [before[0], before[2]]);
    assert!(c.layout_key.get().is_none());
}

#[test]
#[should_panic(expected = "each() keys must be unique")]
fn a_keyed_list_refuses_two_rows_with_one_key() {
    let _ = column([]).each(|| vec![1, 1], |item| *item, |_| label("row"));
}

#[test]
fn keyed_rows_track_their_own_dependencies_and_release_removed_views() {
    let items = signal(vec![1, 2]);
    let accent = signal(10);
    let el = column([]).each(
        move || items.get(),
        |id| *id,
        move |_| label("row").color(accent.get()),
    );
    let Element::Container(c) = el.target() else {
        panic!()
    };
    let removed = c.children.borrow()[0].clone();
    let Element::Leaf(node) = removed.target() else {
        panic!()
    };
    let weak = Rc::downgrade(&node);
    drop(node);
    accent.set(20);
    let Element::Reactive(scope) = &el else {
        panic!()
    };
    assert_eq!(scope.version.get(), scope.rendered.get());
    refresh(&el);
    removed
        .with_leaf::<TextNode, _>(|box_, _| assert_eq!(box_.fg.get(), Some(20)))
        .unwrap();
    drop(removed);
    items.set(vec![2]);
    refresh(&el);
    assert!(weak.upgrade().is_none());
}

#[test]
fn an_inline_character_takes_the_width_of_what_it_shows() {
    let el = input("inline-char", "a\u{E000}b", "")
        .inline(|c| (c == '\u{E000}').then(|| Inline { width: 50, draw: Rc::new(|_| {}) }));
    el.with_leaf::<InputNode, _>(|_, node| {
        let width = |s: &str| node.run_width(&s.chars().collect::<Vec<_>>());
        assert_eq!(width("a\u{E000}b"), width("a") + 50 + width("b"));
        node.caret.set(2);
        node.backspace();
        assert_eq!(&*node.value.borrow(), "ab", "one press removes it whole");
    })
    .unwrap();
}

#[test]
fn bound_input_updates_without_rebuilding_its_scope() {
    let value = signal(String::new());
    let scope = reactive(move || input("bound-input-test", value, ""));
    let Element::Reactive(scope) = scope else { unreachable!() };
    scope
        .inner
        .borrow()
        .with_leaf::<InputNode, _>(|_, node| {
            for c in "abc".chars() {
                node.handle_char(c);
            }
            assert_eq!(value.get(), "abc");
            assert_eq!(scope.version.get(), scope.rendered.get());
            assert!(node.handle_key(0x5A, true, false));
            assert_eq!(value.get(), "");
            assert!(node.handle_key(0x59, true, false));
            assert_eq!(value.get(), "abc");
            value.set("external".into());
            assert_ne!(node.version.get(), node.rendered.get());
            node.sync_value();
            assert_eq!(&*node.value.borrow(), "external");
            value.set(String::new());
            node.sync_value();
            assert_eq!(node.caret.get(), 0);
            assert!(node.undo.borrow().is_empty());
        })
        .unwrap();
}

#[test]
fn a_line_clamp_shows_so_many_lines_and_ends_the_last_in_an_ellipsis() {
    let words = crate::signal("one two three four five six seven eight nine ten".to_string());
    let lbl = text(move || words.get()).font_size(20).line_clamp(2);
    let root = column([lbl.clone()]).width(200);
    crate::layout::layout_root(&root, 200, 400, 0);
    let lines = || lbl.with_leaf::<TextNode, _>(|_, n| n.wrapped()).unwrap();
    assert_eq!(lines().len(), 2, "{:?}", lines());
    assert!(lines()[1].0.ends_with('…') && !lines()[0].0.ends_with('…'), "{:?}", lines());
    assert!(lines().iter().all(|(_, w)| *w <= 200), "{:?}", lines());
    let two = lbl.rect().h;
    let all = label("one two three four five six seven eight nine ten").font_size(20).line_clamp(0);
    crate::layout::layout_root(&column([all.clone()]).width(200), 200, 400, 0);
    assert!(all.rect().h > two);
    let short = label("one").font_size(20).line_clamp(2);
    crate::layout::layout_root(&column([short.clone()]).width(200), 200, 400, 0);
    assert_eq!(short.rect().h * 2, two);
}

#[test]
fn text_ellipsis_truncates_single_line_text_to_laid_out_inner_width() {
    let content = signal("very long text string that should truncate".to_string());
    let lbl = text(move || content.get()).font_size(14).padding_x(4).text_ellipsis(true);
    let root = column([lbl.clone()]).width(80);
    crate::layout::layout_root(&root, 80, 100, 0);
    assert_eq!(lbl.rect().w, 80);
    lbl.with_leaf::<TextNode, _>(|box_, node| {
        let inner_w = box_.content_rect().w;
        let (displayed, width) = node.display_text(inner_w);
        assert!(displayed.ends_with('…'), "expected ellipsis, got {displayed:?}");
        assert!(width <= inner_w);
    })
    .unwrap();

    let short = label("ok").font_size(14).text_ellipsis(true);
    let root2 = column([short.clone()]).width(200);
    crate::layout::layout_root(&root2, 200, 100, 0);
    short
        .with_leaf::<TextNode, _>(|box_, node| {
            let (displayed, _) = node.display_text(box_.content_rect().w);
            assert_eq!(displayed, "ok");
        })
        .unwrap();
}

#[test]
fn text_cut_by_an_ellipsis_is_cut_once_for_a_width() {
    crate::render::record::start_for_test([400, 100]);
    let content = signal("very long text string that should truncate".to_string());
    let lbl = text(move || content.get()).font_size(14).text_ellipsis(true);
    crate::layout::layout_root(&column([lbl.clone()]).width(80), 80, 100, 0);
    let shown = |room: i32| lbl.with_leaf::<TextNode, _>(|_, node| {
        let before = crate::win::engine_calls();
        let shown = node.display_text(room).0;
        (shown, crate::win::engine_calls() - before)
    }).unwrap();
    let (cut, measures) = shown(80);
    assert!(cut.starts_with("very") && cut.ends_with('…') && measures > 2, "{cut:?} after {measures}");
    assert_eq!(shown(80), (cut.clone(), 0));
    let (longer, _) = shown(120);
    assert!(longer.len() > cut.len());
    assert_eq!(shown(80).0, cut);

    let lbl = lbl.clone().text_ellipsis_at(Ellipsis::Start);
    let start = lbl.with_leaf::<TextNode, _>(|_, node| node.display_text(80).0).unwrap();
    assert!(start.starts_with('…'), "{start:?}");
    let lbl = lbl.text_ellipsis_at(Ellipsis::End).font_size(28);
    let large = lbl.with_leaf::<TextNode, _>(|_, node| node.display_text(80).0).unwrap();
    assert!(large.len() < cut.len(), "{large:?} at twice the size");

    lbl.with_leaf::<TextNode, _>(|_, node| {
        *node.value.borrow_mut() = "another value that is as long as that".into();
        node.restyled();
        assert!(node.display_text(80).0.starts_with("a"));
    }).unwrap();
    crate::render::record::stop();
}

// `InputNode::wrap` as it was before it wrapped again from an edit: the reference.
fn wrap_reference(chars: &[char], width: i32, mut measure: impl FnMut(&str) -> i32) -> Vec<(usize, usize)> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut last_space: Option<usize> = None;
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '\n' {
            lines.push((start, i));
            start = i + 1;
            i += 1;
            last_space = None;
            continue;
        }
        let text: String = chars[start..=i].iter().collect();
        let w = measure(&text);
        if w > width && i > start {
            let br = last_space.unwrap_or(i);
            if br == start {
                lines.push((start, i));
                start = i;
            } else {
                lines.push((start, br));
                start = if chars[br] == ' ' { br + 1 } else { br };
            }
            i = start;
            last_space = None;
        } else {
            if chars[i] == ' ' {
                last_space = Some(i);
            }
            i += 1;
        }
    }
    lines.push((start, chars.len()));
    lines
}

// Quarter pixels that differ by char, a pair pulled in further than its second char is
// wide, and a round up per call: a prefix one char longer can measure narrower, and a line
// is not the sum of its chars.
fn kerned(s: &str) -> i32 {
    let mut quarters = 0;
    let mut prev = '\0';
    for c in s.chars() {
        quarters += match c {
            'i' | 'l' => 9,
            'm' | 'w' => 27,
            ' ' => 11,
            '😀' => 33,
            _ => 17,
        };
        quarters += match (prev, c) {
            ('a', 'v') => -24,
            ('o', ' ') | ('f', 'i') => -6,
            ('w', ' ') => 5,
            _ => 0,
        };
        prev = c;
    }
    (quarters + 3) / 4
}

const LETTERS: [char; 12] = ['a', 'v', 'o', 'f', 'i', 'w', 'm', 'l', 't', 'e', 'n', '😀'];

// A linear congruential generator: the same cases on every run.
struct Rng(u32);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) as usize % n.max(1)
    }

    // Mostly letters, a space now and then, at times a newline.
    fn any_char(&mut self) -> char {
        match self.below(10) {
            0 | 1 => ' ',
            2 => '\n',
            _ => LETTERS[self.below(LETTERS.len())],
        }
    }

    fn text(&mut self, len: usize) -> Vec<char> {
        (0..len).map(|_| self.any_char()).collect()
    }

    // `text` after one edit: a char typed or text pasted at a place, a char or a part taken
    // out, a part replaced, cut to a prefix, or all of it new.
    fn edit(&mut self, text: &[char]) -> Vec<char> {
        let (a, b) = (self.below(text.len() + 1), self.below(text.len() + 1));
        let (a, b) = (a.min(b), a.max(b));
        let mut out = text[..a].to_vec();
        match self.below(8) {
            0 | 1 => {
                out.push(self.any_char());
                out.extend_from_slice(&text[a..]);
            }
            2 => {
                let len = 1 + self.below(30);
                out.extend(self.text(len));
                out.extend_from_slice(&text[a..]);
            }
            3 => out.extend_from_slice(&text[(a + 1).min(text.len())..]),
            4 => out.extend_from_slice(&text[b..]),
            5 => {
                let len = self.below(12);
                out.extend(self.text(len));
                out.extend_from_slice(&text[b..]);
            }
            6 => {}
            _ => {
                let len = self.below(90);
                out = self.text(len);
            }
        }
        out
    }
}

#[test]
fn an_input_wrapped_again_from_an_edit_wraps_as_its_text_wrapped_whole() {
    let key = InputWrapKey { width: 0, size: 0, weight: 0, face: Face::Ui };
    let measure = |chars: &[char]| kerned(&chars.iter().collect::<String>());
    let shown = |chars: &[char]| chars.iter().collect::<String>();
    let mut rng = Rng(0x9B05_688C);
    // 1 is narrower than any char; 2 000 holds any line of these texts.
    for width in [1, 6, 13, 25, 40, 70, 2_000] {
        for _ in 0..16 {
            let len = rng.below(120);
            let mut text = rng.text(len);
            let mut wrap = InputWrap::new(key, text.clone(), width, measure);
            assert_eq!(wrap.lines, wrap_reference(&text, width, kerned), "{:?} at {width}", shown(&text));
            // Each text is wrapped again from the wrap of the one before, as typing does.
            for _ in 0..20 {
                let next = rng.edit(&text);
                wrap = wrap.rewrap(next.clone(), width, measure);
                let whole = InputWrap::new(key, next.clone(), width, measure);
                let expected = wrap_reference(&next, width, kerned);
                assert_eq!(whole.lines, expected, "{:?} at {width}", shown(&next));
                assert_eq!(wrap.lines, expected, "{:?} -> {:?} at {width}", shown(&text), shown(&next));
                // Never less than what the lines read, so the next edit keeps none it reaches.
                assert!(wrap.reach.iter().zip(&whole.reach).all(|(kept, read)| kept >= read));
                assert!(wrap.reach.windows(2).all(|pair| pair[0] <= pair[1]));
                assert_eq!(wrap.reach.last(), Some(&next.len()));
                text = next;
            }
        }
    }
}

#[test]
fn an_edit_wraps_again_only_the_lines_it_can_reach() {
    let key = InputWrapKey { width: 0, size: 0, weight: 0, face: Face::Ui };
    let count = Cell::new(0usize);
    // 7 px a char: 20 chars to a line of 140.
    let measure = |chars: &[char]| {
        count.set(count.get() + 1);
        7 * chars.len() as i32
    };
    let even = |s: &str| 7 * s.chars().count() as i32;
    let text_of = |paragraphs: &[String]| paragraphs.join("\n").chars().collect::<Vec<char>>();
    let step = |wrap: InputWrap, next: Vec<char>| {
        let wrap = wrap.rewrap(next.clone(), 140, measure);
        assert_eq!(wrap.lines, wrap_reference(&next, 140, even));
        (wrap, count.replace(0))
    };
    // Thirty paragraphs of three lines each.
    let mut paragraphs: Vec<String> = (0..30).map(|i| format!("{i} the quick brown fox jumps over the lazy dog")).collect();
    let wrap = InputWrap::new(key, text_of(&paragraphs), 140, measure);
    let whole = count.replace(0);

    // A char typed in the first paragraph: that paragraph is wrapped again, and the ones
    // after it are its old lines, moved.
    paragraphs[0].insert(12, 'x');
    let (wrap, used) = step(wrap, text_of(&paragraphs));
    assert!(used < 2 * paragraphs[0].len() && used * 15 < whole, "{used} of {whole}");
    // A char typed at the end: the last line alone, each of its chars measured once.
    paragraphs[29].push('y');
    let (wrap, used) = step(wrap, text_of(&paragraphs));
    assert_eq!(used, "lazy dogy".len());
    // A paragraph taken out: nothing measured.
    paragraphs.remove(5);
    let (wrap, used) = step(wrap, text_of(&paragraphs));
    assert_eq!(used, 0);
    // A paragraph pasted in: that paragraph alone, and taken out again (undone): nothing.
    paragraphs.insert(12, "a new one".to_string());
    let (wrap, used) = step(wrap, text_of(&paragraphs));
    assert_eq!(used, "a new one".len());
    paragraphs.remove(12);
    let (_, used) = step(wrap, text_of(&paragraphs));
    assert_eq!(used, 0);
}

/// Typing into an input whose width nobody sized anything by (in a column) measures none of
/// its whole text and asks for no relayout it would not have needed: after every edit and
/// update, laying the whole tree out again from nothing moves no box. In a row, which sizes
/// the input by its width, the width is still measured and each change of it still relays out.
fn relayout_tree(tree: &Element, w: i32, h: i32) {
    if let Element::Container(c) = tree { c.forget_layout(); }
    crate::layout::layout_root(tree, w, h, 0);
}

fn update_input(node: &InputNode, box_: &BoxStyle, el: &Element, relayout: &mut bool) -> Option<Rect> {
    let (mut damage, mut repaint) = (crate::damage::Damage::new(), Vec::new());
    let mut ctx = UpdateCtx { damage: &mut damage, relayout, repaint_after_layout: &mut repaint, el };
    Leaf::update(node, box_, el, &mut ctx);
    damage.rects.iter().copied().reduce(|a, b| a.union(b))
}

fn random_input_edit(node: &InputNode, source: Signal<String>, rng: &mut Rng, cut_max: usize) {
    let len = node.char_count();
    match rng.below(11) {
        0..=2 => {
            node.move_caret(rng.below(len + 1));
            match rng.any_char() {
                '\n' => node.handle_key(0x0D, false, true),
                c => node.handle_char(c),
            };
        }
        3 => { node.handle_key(0x08, false, false); }
        4 => { node.handle_key(0x2E, false, false); }
        5 => {
            let n = 1 + rng.below(20);
            let pasted: String = rng.text(n).into_iter().collect();
            node.insert_str(&pasted, input::EditKind::Clipboard);
        }
        // Each brings a selection back: typed over, it would leave little text to wrap.
        6 => { node.handle_key(0x5A, true, false); node.sel.set(None); }
        7 => { node.handle_key(0x59, true, false); node.sel.set(None); }
        8 => {
            let keys = [0x25, 0x27, 0x24, 0x23, 0x26, 0x28];
            node.handle_key(keys[rng.below(keys.len())], false, rng.below(2) == 0);
        }
        9 => {
            let from = rng.below(len + 1);
            node.sel.set(Some(from));
            node.caret.set((from + rng.below(cut_max)).min(len));
            node.handle_key(0x2E, false, false);
        }
        _ => {
            let value = node.value.borrow().clone();
            let at = char_to_byte(&value, rng.below(len + 1));
            source.set(format!("{}@name {}", &value[..at], &value[at..]));
            node.sync_value();
        }
    }
}

#[test]
fn an_input_nobody_sized_by_its_width_is_not_measured_whole_on_each_edit() {
    let (w, h) = (300, 400);
    crate::render::record::start_for_test([w as u32, h as u32]);
    for in_row in [false, true] {
        let key = if in_row { "unasked-width-row" } else { "unasked-width-column" };
        let el = input(key, signal(String::new()), "type here").multiline(true).auto_height(20, 380);
        let tree = if in_row { column([row([el.clone()])]).width(260) } else { column([el.clone()]).width(260) };
        let rects = || {
            let mut out = Vec::new();
            fn walk(e: &Element, out: &mut Vec<Rect>) {
                out.push(e.rect());
                if let Element::Container(c) = e {
                    for k in c.children.borrow().iter() { walk(k, out); }
                }
            }
            walk(&tree, &mut out);
            out
        };
        crate::layout::layout_root(&tree, w, h, 0);
        focus(key);
        let mut rng = Rng(0x51DE_7A11 ^ in_row as u32);
        let mut relayouts = 0u32;
        el.with_leaf::<InputNode, _>(|box_, node| {
            for _ in 0..300 {
                match rng.below(8) {
                    0 => { node.handle_key(0x08, false, false); }
                    1 => { node.handle_key(0x0D, false, true); }
                    _ => { node.handle_char(rng.any_char()); }
                }
                let mut relayout = false;
                update_input(node, box_, &el, &mut relayout);
                if relayout {
                    relayouts += 1;
                    relayout_tree(&tree, w, h);
                    continue;
                }
                // What the update kept must be what a layout from nothing gives.
                let kept = rects();
                relayout_tree(&tree, w, h);
                assert_eq!(rects(), kept, "a box moved that the update did not relay out ({key})");
            }
        });
        el.with_leaf::<InputNode, _>(|_, node| {
            if in_row {
                // The row sized the input by its width: it was worked out, and each change of
                // it relaid the row out.
                assert!(node.natural_w.get().is_some());
                assert!(relayouts > 50, "{relayouts}");
            } else {
                // Nothing asked for the width of an input filling its column: never measured.
                assert_eq!(node.natural_w.get(), None);
            }
        });
    }
}

#[test]
fn an_input_keeps_for_its_rebuild_what_it_holds_and_repaints_from_the_highest_line_that_changed() {
    let (w, h) = (240, 400);
    crate::render::record::start_for_test([w as u32, h as u32]);
    let source = signal(String::new());
    let el = input("kept-for-rebuild-test", source, "").multiline(true).auto_height(20, 380);
    let tree = column([el.clone()]).width(200);
    crate::layout::layout_root(&tree, w, h, 0);
    focus("kept-for-rebuild-test");
    el.with_leaf::<InputNode, _>(|box_, node| {
        let paragraphs: Vec<String> = (0..10).map(|i| format!("{i} the quick brown fox jumps over the lazy dog")).collect();
        node.insert_str(&paragraphs.join("\n"), input::EditKind::Clipboard);
        let mut rng = Rng(0x2F6B_A11C);
        let mut narrowed = 0;
        let mut relayout = false;
        // What a paint shows: each line's text, and the lines the caret and the selection are on.
        let shown = |node: &InputNode| {
            let chars = node.chars();
            let wrapped = node.wrapped.borrow().clone();
            let lines: Vec<String> = wrapped.iter().map(|(s, e)| chars[*s..*e].iter().collect()).collect();
            let caret = node.clamp_caret(node.caret.get());
            let marks = (line_for(&wrapped, caret), node.sel_range().map(|(a, _)| line_for(&wrapped, a)), caret, node.sel_range());
            (lines, marks)
        };
        for step in 0..400 {
            update_input(node, box_, &el, &mut relayout);
            if relayout {
                relayout_tree(&tree, w, h);
                relayout = false;
            }
            let (before, (caret_line, sel_line, caret, sel)) = shown(node);
            random_input_edit(node, source, &mut rng, 60);
            // Right after a caret is told, what a rebuild takes back is all the input holds,
            // as when every caret copied it all (a key that changed nothing tells none).
            node.emit_caret();
            INPUT_STATES.with(|m| {
                let m = m.borrow();
                let saved = m.get("kept-for-rebuild-test").expect("saved");
                assert_eq!(saved.value, *node.value.borrow(), "step {step}");
                assert_eq!((saved.caret, saved.sel, saved.hist_kind), (node.caret.get(), node.sel.get(), node.hist_kind.get()), "step {step}");
                assert_eq!(saved.undo, *node.undo.borrow(), "step {step}");
                assert_eq!(saved.redo, *node.redo.borrow(), "step {step}");
            });
            let Some(damaged) = update_input(node, box_, &el, &mut relayout) else { continue };
            if relayout {
                // Laid out again, it is painted whole.
                relayout_tree(&tree, w, h);
                relayout = false;
                continue;
            }
            let r = box_.rect.get();
            if damaged.y > r.y + 1 {
                narrowed += 1;
            }
            // Above the damage: the same lines, and no caret or selection there before or now.
            let (after, (caret_line2, sel_line2, caret2, sel2)) = shown(node);
            let lh = node.line_h();
            let above = |li: usize| r.y + box_.pad_y.get() + (li as i32 + 1) * lh <= damaged.y;
            for (li, line) in after.iter().enumerate().filter(|(li, _)| above(*li)) {
                assert_eq!(Some(line), before.get(li), "step {step}: line {li} above {damaged:?}");
            }
            if (caret, sel) != (caret2, sel2) {
                for line in [Some(caret_line), Some(caret_line2), sel_line, sel_line2].into_iter().flatten() {
                    assert!(!above(line), "step {step}: the caret or the selection on line {line}, above {damaged:?}");
                }
            }
            // Painting what the clip reaches draws what painting every line does.
            for _ in 0..2 {
                let y = r.y + rng.below(r.h.max(1) as usize) as i32;
                let clip = Rect { x: r.x, y, w: r.w, h: 1 + rng.below(40) as i32 };
                let paint = |all: bool| {
                    ALL_LINES.set(all);
                    crate::win::push_clip(clip);
                    node.paint(box_, 0xFFFFFF);
                    crate::win::pop_clip();
                    crate::render::record::take_shown()
                };
                assert_eq!(paint(true), paint(false), "step {step}: clip {clip:?}");
            }
        }
        assert!(narrowed >= 20, "the damage was narrowed {narrowed} times");
    });
    ALL_LINES.set(false);
    blur();
    crate::render::record::stop();
}

#[test]
fn a_multiline_input_wraps_after_each_edit_as_its_text_wrapped_whole() {
    let source = signal(String::new());
    let el = input("wrap-again-test", source, "");
    el.with_leaf::<InputNode, _>(|_, node| {
        node.multiline.set(true);
        // Without a text engine a char is 7 px wide at the default size.
        let paragraphs: Vec<String> = (0..12).map(|i| format!("{i} the quick brown fox jumps over the lazy dog")).collect();
        let mut rng = Rng(0x1F83_D9AB);
        for width in [1, 45, 100, 330] {
            source.set(String::new());
            node.sync_value();
            node.insert_str(&paragraphs.join("\n"), input::EditKind::Clipboard);
            let (mut again, mut whole) = (0u64, 0u64);
            for step in 0..150 {
                random_input_edit(node, source, &mut rng, 20);
                WRAP_MEASURES.with(|n| n.set(0));
                let lines = node.wrap(width);
                again += WRAP_MEASURES.with(|n| n.get());
                let mut count = 0u64;
                let expected = wrap_reference(&node.chars(), width, |s| {
                    count += 1;
                    node.measure(s).0
                });
                whole += count;
                assert_eq!(lines, expected, "step {step} at {width}: {:?}", node.value.borrow());
                *node.wrapped.borrow_mut() = lines;
            }
            assert!(again * 3 < whole, "{again} measures to wrap the edits again, {whole} to wrap them whole, at {width}");
        }
    })
    .unwrap();
}
#[test]
fn what_is_disabled_hears_no_press_and_what_is_behind_it_neither() {
    let (hits, behind, on) = (signal(0), signal(0), signal(false));
    let hit = move || hits.set(hits.get_untracked() + 1);
    let all = [
        button("a", hit), checkbox("a", on).on_click(hit), switch("a", on), slider(0, 9, 3, move |_| hit()),
        crate::item("a", hit), column([button("a", hit)]), label("a").on_click(hit).on_pointer_down(hit).on_context_menu(move |_, _| hit()),
    ].map(|el| el.disabled(true));
    let root = column(all.clone()).on_click(move || behind.set(behind.get_untracked() + 1)).width(200);
    crate::engine::layout_tree(&root, 200, 400);
    for el in &all {
        let r = el.rect();
        assert!(crate::engine::click_at(&root, r.x + 5, r.y + 5));
        crate::engine::context_menu_at(&root, r.x + 5, r.y + 5);
        crate::engine::release(0, 0);
        assert!(!el.press());
        assert_eq!((hits.get(), behind.get(), on.get()), (0, 0, false));
        el.clone().disabled(false);
        assert!(el.with_box(|s| s.opacity.get() == 1.0));
    }
    crate::engine::click_at(&root, all[0].rect().x + 5, all[0].rect().y + 5);
    crate::engine::release(0, 0);
    assert_eq!(hits.get(), 1);
}

#[test]
fn what_is_disabled_fades_unless_the_app_says_how() {
    let off = signal(true);
    let at = |el: &Element| el.with_box(|s| s.opacity.get());
    let plain = button("a", || {}).disabled(move || off.get());
    let own = button("a", || {}).disabled(move || off.get()).opacity(move || if off.get() { 0.2 } else { 1.0 });
    let first = button("a", || {}).opacity(move || if off.get() { 0.2 } else { 1.0 }).disabled(move || off.get());
    let root = column([plain.clone(), own.clone(), first.clone()]);
    for (now, fade, given) in [(true, crate::look::DISABLED, 0.2), (false, 1.0, 1.0), (true, crate::look::DISABLED, 0.2)] {
        off.set(now);
        crate::engine::update_for_test(&root);
        assert_eq!([at(&plain), at(&own), at(&first)], [fade, given, given]);
    }
}

#[test]
fn the_focus_goes_past_what_is_disabled_and_leaves_it() {
    let state = std::rc::Rc::new(crate::window::State::default());
    crate::window::enter(&state, || {
        let off = signal(false);
        let group = column([input("off-field", "", ""), button("b", || {}).focusable("off-button")]).disabled(move || off.get());
        let late = input("off-late", "", "").disabled(move || !off.get());
        let root = column([button("a", || {}).focusable("off-first"), group, late, button("c", || {}).focusable("off-last")]);
        crate::win::set_root(root.clone());
        let settle = || {
            crate::engine::frame_for_test(&root, 300, 300);
            crate::win::run_tasks();
            crate::engine::frame_for_test(&root, 300, 300);
        };
        let round = || {
            focus("off-first");
            let mut seen = Vec::new();
            loop {
                crate::engine::focus_next(false);
                let key = focus_key().unwrap();
                if key == "off-first" { return seen; }
                seen.push(key);
            }
        };
        settle();
        assert_eq!(round(), ["off-field", "off-button", "off-last"]);
        focus("off-field");
        settle();
        assert!(crate::engine::char_input('x'));
        off.set(true);
        settle();
        assert_eq!(focus_key(), None);
        assert_eq!(round(), ["off-late", "off-last"]);
        focus("off-late");
        settle();
        assert!(crate::engine::char_input('y'), "one that starts disabled types later");
        focus("off-field");
        settle();
        assert!(!crate::engine::char_input('x') && focus_key().as_deref() != Some("off-field"));
    });
}

#[test]
fn an_icon_stands_before_the_label_and_alone_makes_a_square() {
    const HOME: &str = r#"<svg viewBox="0 0 24 24"><path d="M10 20v-6h4v6h5v-8h3L12 3L2 12h3v8z"/></svg>"#;
    let size = |el: Element| {
        el.with_leaf::<ButtonNode, _>(|s, leaf| (leaf.natural_width(s), leaf.layout_height(s, 0, None))).unwrap()
    };
    let plain = size(button("Home", || {}));
    let with = size(button("Home", || {}).icon(HOME));
    assert_eq!(with, (plain.0 + 18 + 8, plain.1));
    let alone = size(button("", || {}).icon(HOME));
    assert_eq!(alone, (36, plain.1));
    assert_eq!(size(button("", || {}).icon(HOME).padding_x(20)).0, 58);
}

#[test]
#[should_panic(expected = "icon() requires a button")]
fn only_a_button_takes_an_icon() {
    label("Home").icon("<svg/>");
}
