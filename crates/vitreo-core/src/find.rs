//! Find in page: what matches is painted over the text as it stands, without changing it
//! (the DOM's `CSS.highlights`). The app says what it looks for and which match is the active
//! one; `.find_scope` names the parts of the page it may be found in.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::element::{Element, Rect};
use crate::leaf::{Leaf, LeafNode};
use crate::select::try_text;

/// What to look for, ignoring case.
#[derive(Clone, Debug, PartialEq)]
pub struct Find {
    pub text: String,
    /// The scope and the place in it, counted in reading order, of the active match.
    pub active: Option<(u64, usize)>,
    /// Text and background of a match, and of the active one.
    pub colors: (u32, u32),
    pub active_colors: (u32, u32),
}

/// The one word being read aloud, shown apart from what is looked for.
#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    /// The `.find_scope` it is in.
    pub scope: u64,
    /// The whole text of its paragraph, and which of the paragraphs with that text it is.
    pub block: (String, usize),
    /// The word and which of its occurrences in the paragraph it is, as `matches_in` counts.
    pub word: (String, usize),
    /// Its text and background.
    pub colors: (u32, u32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Look {
    Match,
    Active,
    Read,
}

type Marks = Vec<(*const LeafNode<dyn Leaf>, Vec<(usize, usize, Look)>)>;

thread_local! {
    static FIND: RefCell<Option<Rc<Find>>> = const { RefCell::new(None) };
    static READING: RefCell<Option<Rc<Reading>>> = const { RefCell::new(None) };
    static READING_RECT: Cell<Option<Rect>> = const { Cell::new(None) };
    static ON: Cell<bool> = const { Cell::new(false) };
    static MARKS: RefCell<Marks> = const { RefCell::new(Vec::new()) };
    static ACTIVE_RECT: Cell<Option<Rect>> = const { Cell::new(None) };
    static INK: Cell<Option<u32>> = const { Cell::new(None) };
}

/// Shows the matches of `find`, or none. The window is painted again when this changes it.
pub fn set_find(find: Option<Find>) {
    let find = find.filter(|f| !f.text.trim().is_empty());
    let same = FIND.with(|f| f.borrow().as_deref() == find.as_ref());
    if same {
        return;
    }
    ACTIVE_RECT.set(None);
    FIND.with(|f| *f.borrow_mut() = find.map(Rc::new));
    changed();
}

fn changed() {
    ON.set(FIND.with(|f| f.borrow().is_some()) || READING.with(|r| r.borrow().is_some()));
    if crate::window::current().is_some() {
        let (w, h) = crate::win::size();
        crate::engine::invalidate_region(Rect { x: 0, y: 0, w, h });
    }
}

/// Shows the word being read, or none; `set_find` is left as it is.
pub fn set_reading(reading: Option<Reading>) {
    if READING.with(|r| r.borrow().as_deref() == reading.as_ref()) {
        return;
    }
    READING_RECT.set(None);
    READING.with(|r| *r.borrow_mut() = reading.map(Rc::new));
    changed();
}

/// Where the word being read is, once what holds it has been painted.
pub fn reading_rect() -> Option<Rect> {
    READING_RECT.get()
}

/// Where the active match is, once what holds it has been painted.
pub fn active_match_rect() -> Option<Rect> {
    ACTIVE_RECT.get()
}

/// The places of `needle` in `text`, in characters, ignoring case. They do not overlap.
pub fn matches_in(text: &str, needle: &str) -> Vec<(usize, usize)> {
    let fold = |s: &str| -> Vec<char> { s.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect() };
    let (text, needle) = (fold(text), fold(needle));
    let (mut out, mut at) = (Vec::new(), 0);
    while !needle.is_empty() && at + needle.len() <= text.len() {
        if text[at..at + needle.len()] == needle[..] {
            out.push((at, at + needle.len()));
            at += needle.len();
        } else {
            at += 1;
        }
    }
    out
}

impl Element {
    /// Text in here is searched by `set_find`; `id` names the part to the app.
    pub fn find_scope(self, id: u64) -> Element {
        self.with_box(|s| s.cold_mut().set(|c| &c.find_scope, Some(id)));
        self
    }
}

fn joined(words: &[Rc<LeafNode<dyn Leaf>>]) -> (String, Vec<usize>) {
    let (mut text, mut starts, mut len) = (String::new(), Vec::with_capacity(words.len()), 0);
    let mut before: Option<Rect> = None;
    for leaf in words {
        let at = leaf.box_.rect.get();
        if before.is_some_and(|b| crate::select::spaced(b, at)) {
            text.push(' ');
            len += 1;
        }
        starts.push(len);
        let said = try_text(leaf).map(|node| node.sel_text(&leaf.box_, 0, usize::MAX)).unwrap_or_default();
        len += said.chars().count();
        text.push_str(&said);
        before = Some(at);
    }
    (text, starts)
}

fn mark(words: &[Rc<LeafNode<dyn Leaf>>], starts: &[usize], (from, to): (usize, usize), look: Look, marks: &mut Marks) {
    let mut first = true;
    for (leaf, start) in words.iter().zip(starts) {
        let Some(node) = try_text(leaf) else { continue };
        let len = node.sel_len(&leaf.box_);
        let (a, b) = (from.saturating_sub(*start), to.saturating_sub(*start).min(len));
        if a >= b || *start >= to {
            continue;
        }
        // Known from the layout: the match may be where the clip keeps it from being painted.
        if look != Look::Match && std::mem::take(&mut first) {
            let rect = node.range_rects(&leaf.box_, a, b).first().copied();
            if look == Look::Read { READING_RECT.set(rect) } else { ACTIVE_RECT.set(rect) }
        }
        let at = Rc::as_ptr(leaf);
        match marks.iter_mut().find(|(l, _)| std::ptr::addr_eq(*l, at)) {
            Some((_, found)) => found.push((a, b, look)),
            None => marks.push((at, vec![(a, b, look)])),
        }
    }
}

pub(crate) fn enter(el: &Element) -> bool {
    if !ON.get() {
        return false;
    }
    let Some(id) = el.box_style().filter(|s| s.has_cold()).and_then(|s| s.find_scope.get()) else { return false };
    let find = FIND.with(|f| f.borrow().clone());
    let reading = READING.with(|r| r.borrow().clone()).filter(|r| r.scope == id);
    if find.is_none() && reading.is_none() {
        return false;
    }
    let (mut nth, mut alike) = (0, 0);
    let mut marks: Marks = Vec::new();
    for words in crate::select::paragraphs(el) {
        let (text, starts) = joined(&words);
        for (a, b) in find.iter().flat_map(|find| matches_in(&text, &find.text)) {
            nth += 1;
            let active = find.as_ref().is_some_and(|find| find.active == Some((id, nth - 1)));
            mark(&words, &starts, (a, b), if active { Look::Active } else { Look::Match }, &mut marks);
        }
        if let Some(reading) = reading.as_ref().filter(|r| r.block.0.trim() == text.trim()) {
            if alike == reading.block.1 {
                if let Some(at) = matches_in(&text, &reading.word.0).get(reading.word.1) {
                    mark(&words, &starts, *at, Look::Read, &mut marks);
                }
            }
            alike += 1;
        }
    }
    MARKS.with(|m| *m.borrow_mut() = marks);
    true
}

pub(crate) fn leave() {
    MARKS.with(|m| m.borrow_mut().clear());
}

/// The one color text is drawn in over a match.
pub(crate) fn ink() -> Option<u32> {
    INK.get()
}

pub(crate) fn paint_over(leaf: &Rc<LeafNode<dyn Leaf>>) {
    if !ON.get() {
        return;
    }
    let at = Rc::as_ptr(leaf);
    let found = MARKS.with(|m| m.borrow().iter().find(|(l, _)| std::ptr::addr_eq(*l, at)).map(|(_, f)| f.clone()));
    let (Some(found), Some(node)) = (found, try_text(leaf)) else { return };
    for (a, b, look) in found {
        let colors = match look {
            Look::Match => FIND.with(|f| f.borrow().as_ref().map(|f| f.colors)),
            Look::Active => FIND.with(|f| f.borrow().as_ref().map(|f| f.active_colors)),
            Look::Read => READING.with(|r| r.borrow().as_ref().map(|r| r.colors)),
        };
        let Some((fg, bg)) = colors else { continue };
        let rects = node.range_rects(&leaf.box_, a, b);
        for r in rects {
            crate::win::push_clip(r);
            crate::raster::fill(r, bg);
            INK.set(Some(fg));
            leaf.state.paint(&leaf.box_, fg);
            INK.set(None);
            crate::win::pop_clip();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phrase_is_found_across_the_words_of_a_paragraph() {
        use crate::{label, row};
        let words: Vec<Element> = ["Hidden", "paragraph", "with"].iter().map(|w| label(*w).margin_right(4)).collect();
        let line = row(words).flex_wrap().width(60);
        crate::layout::layout_root(&crate::column([line.clone()]), 400, 200, 0);
        let paragraphs = crate::select::paragraphs(&line);
        assert_eq!(paragraphs.len(), 1);
        let (text, starts) = joined(&paragraphs[0]);
        assert_eq!((text.as_str(), starts.as_slice()), ("Hidden paragraph with", [0, 7, 17].as_slice()));
        let mut marks = Vec::new();
        mark(&paragraphs[0], &starts, (3, 10), Look::Active, &mut marks);
        let found: Vec<_> = marks.iter().map(|(_, f)| f[0]).collect();
        assert_eq!(found, [(3, 6, Look::Active), (0, 3, Look::Active)]);
    }

    #[test]
    fn the_word_read_is_one_occurrence_in_one_of_the_paragraphs_alike() {
        use crate::{column, label};
        let page = column([label("to be or not to be"), label("other"), label("to be or not to be")]).find_scope(5);
        crate::layout::layout_root(&column([page.clone()]), 400, 200, 0);
        let word = Reading { scope: 5, block: ("to be or not to be".into(), 1), word: ("be".into(), 1), colors: (1, 2) };
        set_reading(Some(word.clone()));
        assert!(enter(&page));
        let marks = MARKS.with(|m| m.borrow().clone());
        assert_eq!(marks.iter().map(|(_, f)| f.clone()).collect::<Vec<_>>(), [vec![(16, 18, Look::Read)]]);
        let third = page.with_container(|c| c.children.borrow()[2].rect()).unwrap();
        assert_eq!(reading_rect().map(|r| r.y), Some(third.y));
        leave();
        set_reading(Some(Reading { scope: 6, ..word }));
        assert!(!enter(&page) && reading_rect().is_none());
        set_reading(None);
        assert!(!ON.get());
    }

    #[test]
    fn matches_ignore_case_and_do_not_overlap() {
        assert_eq!(matches_in("Clamp the CLAMP", "clamp"), [(0, 5), (10, 15)]);
        assert_eq!(matches_in("aaa", "aa"), [(0, 2)]);
        assert_eq!(matches_in("ação", "ÇÃ"), [(1, 3)]);
        assert!(matches_in("abc", "").is_empty());
    }
}
