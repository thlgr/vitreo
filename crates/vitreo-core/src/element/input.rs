use std::cell::{Cell, RefCell};
use std::hash::Hash;
use std::rc::{Rc, Weak};

use crate::leaf::{leaf_cyclic, Leaf, LeafNode, PointerResult, UpdateCtx};
use crate::look;
use crate::signal::{tracked, Listener, Signal};
use crate::style::BoxStyle;
use crate::styled::{InputRun, InputStyle, LineBox, RunLook, RunShow};
use crate::{Face, Rect};

use super::focus::{
    caret_of, focus, focused, new_hist, SavedInput, CARETS, CARET_LINE, INPUT_STATES, SELECT_ALL,
};
use super::text::hash_with;
#[cfg(test)]
use super::text::{ALL_LINES, WRAP_MEASURES};
use super::{Border, Cursor, Element, TextAlign, BASE_FONT};

pub enum InputValue {
    Text(String),
    Signal(Signal<String>),
}

impl<T: Into<String>> From<T> for InputValue {
    fn from(value: T) -> Self {
        Self::Text(value.into())
    }
}

impl From<Signal<String>> for InputValue {
    fn from(value: Signal<String>) -> Self {
        Self::Signal(value)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct InputWrapKey {
    pub(super) width: i32,
    pub(super) size: i32,
    pub(super) weight: i32,
    pub(super) face: Face,
}

/// Cached multiline wrap for incremental rewrapping on edits.
pub(super) struct InputWrap {
    pub(super) key: InputWrapKey,
    pub(super) text: Vec<char>,
    pub(super) lines: Vec<(usize, usize)>,
    /// For each line, the furthest char the wrap had read by the end of it.
    pub(super) reach: Vec<usize>,
    /// How many lines the wrap before this one left as they were.
    pub(super) kept: usize,
}

/// What an input shows in place of one character (`Element::inline`): a chip or an icon in the
/// text. The caret steps over it and an edit removes it whole, for it is one character.
#[derive(Clone)]
pub struct Inline {
    pub width: i32,
    /// Draws it, in a box `width` wide and one line high.
    pub draw: Rc<dyn Fn(Rect)>,
}

pub struct InputNode {
    pub(super) me: Weak<LeafNode<InputNode>>,
    pub source: Option<Signal<String>>,
    pub listener: Listener,
    pub key: String,
    pub value: RefCell<String>,
    pub placeholder: RefCell<String>,
    pub(super) inline: RefCell<Option<Box<dyn Fn(char) -> Option<Inline>>>>,
    pub(super) style_of: RefCell<Option<Box<StyleOf>>>,
    pub(super) style_listener: Listener,
    /// What `style` was worked out from; none when something else it read changed.
    pub(super) styled_for: RefCell<Option<(Vec<char>, usize, usize)>>,
    style: RefCell<InputStyle>,
    style_rev: Cell<u64>,
    boxes: RefCell<Vec<LineBox>>,
    /// The caret moved: what scrolls the input follows it once it is laid out.
    follow: Cell<bool>,
    goal_x: Cell<Option<i32>>,
    presses: Cell<(u32, Option<crate::clock::Instant>)>,
    pub(super) line_height: Cell<f32>,
    pub natural_w: Cell<Option<i32>>,
    pub multiline: Cell<bool>,
    /// Takes no focus, typing or pointer edits (`<textarea disabled>`).
    pub disabled: Cell<bool>,
    /// A multiline input puts a line break for Enter; Ctrl+Enter submits (`<textarea>`).
    pub enter_newline: Cell<bool>,
    pub(super) masked: Cell<bool>,
    pub max_len: Cell<usize>,
    pub size: Cell<i32>,
    pub weight: Cell<i32>,
    pub face: Cell<Face>,
    pub paint_fg: Cell<u32>,
    pub placeholder_fg: Cell<u32>,
    pub focus_ring: Cell<Option<u32>>,
    pub auto_min: Cell<i32>,
    pub auto_max: Cell<i32>,
    pub(super) resizable: Cell<bool>,
    dragged_h: Cell<Option<i32>>,
    /// The grip is held, this far above the bottom edge.
    grip: Cell<Option<i32>>,
    pub on_change: RefCell<Option<Box<dyn Fn(String)>>>,
    /// `on_change` is running: what it edits belongs to the change it hears of.
    pub(super) changing: Cell<bool>,
    /// Asked before a typed character goes in; true takes it.
    pub(super) on_type: RefCell<Option<Box<dyn Fn(char) -> bool>>>,
    pub(super) on_copy: RefCell<Option<Box<dyn Fn(String) -> String>>>,
    pub on_submit: RefCell<Option<Box<dyn Fn()>>>,
    pub on_escape: RefCell<Option<Box<dyn Fn()>>>,
    pub on_caret: RefCell<Option<Box<dyn Fn(usize)>>>,
    pub caret: Cell<usize>,
    pub sel: Cell<Option<usize>>,
    pub sel_bg: Cell<u32>,
    pub undo: RefCell<Vec<EditSnapshot>>,
    pub redo: RefCell<Vec<EditSnapshot>>,
    pub hist_kind: Cell<EditKind>,
    // The revision of `undo` and `redo` (`save_state`).
    hist: Cell<u64>,
    // The lines the last wrap kept from the one before it (`InputWrap::kept`), until an update reads it.
    wrapped_from: Cell<Option<usize>>,
    // The highest line the caret or the selection was on at the last update: drawn there.
    marked_line: Cell<usize>,
    pub wrapped: RefCell<Vec<(usize, usize)>>,
    wrap_cache: RefCell<Option<InputWrap>>,
    /// Cached wrapped lines for styled text, keyed by `(wrap key, style_rev)`.
    styled_wrap: RefCell<Option<(InputWrapKey, u64, Vec<(usize, usize)>)>>,
    /// Horizontal scroll offset for single-line input (negative when aligned right/center).
    pub scroll_x: Cell<i32>,
    pub align: Cell<TextAlign>,
    pub version: Cell<u64>,
    pub rendered: Cell<u64>,
}

const GRIP: i32 = 15;

/// Undo coalescing boundary; consecutive edits of the same kind merge into one undo step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum EditKind {
    #[default]
    None,
    Typing,
    Delete,
    Clipboard,
    Programmatic,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EditSnapshot {
    pub value: String,
    pub caret: usize,
    pub sel: Option<usize>,
}

pub(super) type StyleOf = dyn Fn(&[char], (usize, usize)) -> InputStyle;


pub(super) fn char_to_byte(s: &str, idx: usize) -> usize {
    s.char_indices().nth(idx).map_or(s.len(), |(b, _)| b)
}

pub(super) fn line_for(ranges: &[(usize, usize)], pos: usize) -> usize {
    ranges.partition_point(|&(_, e)| pos > e).min(ranges.len().saturating_sub(1))
}

impl InputNode {
    pub(super) fn top_mark(&self) -> usize {
        let caret = self.clamp_caret(self.caret.get());
        let top = self.sel.get().map_or(caret, |sel| self.clamp_caret(sel).min(caret));
        line_for(&self.wrapped.borrow(), top)
    }

    pub(super) fn chars(&self) -> Vec<char> {
        self.value.borrow().chars().collect()
    }

    pub(super) fn char_count(&self) -> usize {
        self.value.borrow().chars().count()
    }

    pub(super) fn clamp_caret(&self, n: usize) -> usize {
        n.min(self.char_count())
    }

    pub(super) fn measure(&self, text: &str) -> (i32, i32) {
        crate::win::measure_text_face(text, self.size.get(), self.weight.get(), false, false, self.face.get())
    }

    pub(super) fn invalidate(&self) {
        match self.me.upgrade() {
            Some(node) => crate::engine::invalidate_link(&node.box_.link),
            None => crate::engine::invalidate(),
        }
    }

    fn emit_change(&self) {
        self.invalidate();
        self.version.set(self.version.get() + 1);
        let text = self.value.borrow().clone();
        if let Some(source) = self.source {
            source.set(text.clone());
        }
        if let Some(f) = self.on_change.borrow().as_ref() {
            let outer = self.changing.replace(true);
            f(text);
            self.changing.set(outer);
        }
    }

    pub(super) fn emit_caret(&self) {
        self.invalidate();
        self.version.set(self.version.get() + 1);
        let n = self.caret.get();
        self.follow.set(true);
        self.goal_x.set(None);
        CARETS.with(|c| {
            c.borrow_mut().insert(self.key.clone(), n);
        });
        self.save_state();
        if let Some(f) = self.on_caret.borrow().as_ref() {
            f(n);
        }
    }

    /// Persists state across rebuilds; clones undo/redo stacks only when `hist` changed.
    fn save_state(&self) {
        INPUT_STATES.with(|m| {
            let mut m = m.borrow_mut();
            match m.get_mut(&self.key) {
                Some(saved) if saved.hist == self.hist.get() => {
                    let value = self.value.borrow();
                    if saved.value != *value {
                        saved.value.clone_from(&value);
                    }
                    saved.caret = self.caret.get();
                    saved.sel = self.sel.get();
                    saved.hist_kind = self.hist_kind.get();
                }
                _ => {
                    let state = SavedInput {
                        value: self.value.borrow().clone(),
                        caret: self.caret.get(),
                        sel: self.sel.get(),
                        undo: self.undo.borrow().clone(),
                        redo: self.redo.borrow().clone(),
                        hist_kind: self.hist_kind.get(),
                        hist: self.hist.get(),
                    };
                    m.insert(self.key.clone(), state);
                }
            }
        });
    }

    pub(super) fn sel_range(&self) -> Option<(usize, usize)> {
        let a = self.sel.get()?;
        let c = self.clamp_caret(self.caret.get());
        let (a, c) = (a.min(c), a.max(c));
        if a == c {
            None
        } else {
            Some((a, c))
        }
    }

    fn selected_text(&self) -> Option<String> {
        let (a, b) = self.sel_range()?;
        let val = self.value.borrow();
        Some(val[char_to_byte(&val, a)..char_to_byte(&val, b)].to_string())
    }

    fn snapshot(&self, kind: EditKind) {
        let mut undo = self.undo.borrow_mut();
        if undo.is_empty() || self.hist_kind.get() != kind {
            undo.push(self.now());
            if undo.len() > 100 {
                undo.remove(0);
            }
            self.redo.borrow_mut().clear();
            self.hist.set(new_hist());
        }
        self.hist_kind.set(kind);
    }

    fn now(&self) -> EditSnapshot {
        EditSnapshot {
            value: self.value.borrow().clone(),
            caret: self.clamp_caret(self.caret.get()),
            sel: self.sel.get(),
        }
    }

    fn apply_history(&self, from: &RefCell<Vec<EditSnapshot>>, to: &RefCell<Vec<EditSnapshot>>) -> bool {
        let Some(snap) = from.borrow_mut().pop() else { return false };
        to.borrow_mut().push(self.now());
        self.hist.set(new_hist());
        *self.value.borrow_mut() = snap.value;
        self.caret.set(snap.caret);
        self.sel.set(snap.sel);
        self.hist_kind.set(EditKind::None);
        self.emit_change();
        self.emit_caret();
        true
    }

    pub(super) fn undo(&self) -> bool { self.apply_history(&self.undo, &self.redo) }
    pub(super) fn redo(&self) -> bool { self.apply_history(&self.redo, &self.undo) }

    pub(crate) fn sync_value(&self) {
        let Some(source) = self.source else { return };
        if source.with_untracked(|s| *s == *self.value.borrow()) {
            return;
        }
        *self.value.borrow_mut() = source.get_untracked();
        self.caret.set(self.clamp_caret(caret_of(&self.key).unwrap_or(self.caret.get())));
        self.sel.set(None);
        self.hist_kind.set(EditKind::None);
        self.undo.borrow_mut().clear();
        self.redo.borrow_mut().clear();
        self.hist.set(new_hist());
        self.emit_caret();
    }

    fn replace_range(&self, start: usize, end: usize, insert: &str, new_caret: usize) {
        {
            let mut val = self.value.borrow_mut();
            let (bs, be) = (char_to_byte(&val, start), char_to_byte(&val, end));
            val.replace_range(bs..be, insert);
        }
        self.caret.set(new_caret);
        self.sel.set(None);
        self.emit_change();
        self.emit_caret();
    }

    /// An edit the app makes (`replace_in`), which Undo takes back unless it is part of another.
    pub(super) fn replace_with(&self, range: (usize, usize), with: &str, ends: (usize, usize), own: bool) {
        if own {
            self.hist_kind.set(EditKind::None);
            self.snapshot(EditKind::Programmatic);
        }
        let len = self.char_count();
        let (start, end) = (range.0.min(len), range.1.min(len).max(range.0.min(len)));
        self.replace_range(start, end, with, ends.1);
        if ends.0 != ends.1 {
            self.sel.set(Some(ends.0));
            self.emit_caret();
        }
        if own {
            self.hist_kind.set(EditKind::None);
        }
    }

    pub(crate) fn is_masked(&self) -> bool {
        self.masked.get()
    }

    pub(crate) fn replace_all(&self, text: &str) {
        if self.disabled.get() {
            return;
        }
        self.sel.set(Some(0));
        self.caret.set(self.char_count());
        if text.is_empty() { self.backspace() } else { self.insert_str(text, EditKind::None) }
    }

    pub(super) fn insert_str(&self, s: &str, kind: EditKind) {
        if s.is_empty() {
            return;
        }
        self.snapshot(kind);
        let (start, end) = self.sel_range().unwrap_or_else(|| {
            let c = self.clamp_caret(self.caret.get());
            (c, c)
        });
        let kept_len = self.char_count() - (end - start);
        let room = self.max_len.get().saturating_sub(kept_len);
        let multiline = self.multiline.get();
        let mut filtered = String::new();
        let mut added = 0;
        for c in s.chars().filter(|&c| (matches!(c, '\n' | '\t') && multiline) || !c.is_control()).take(room) {
            filtered.push(c);
            added += 1;
        }
        self.replace_range(start, end, &filtered, start + added);
    }

    pub(super) fn backspace(&self) {
        self.remove(true, |_, caret| caret - 1);
    }

    fn delete(&self) {
        self.remove(false, |_, caret| caret + 1);
    }

    fn remove(&self, back: bool, to: impl Fn(&[char], usize) -> usize) {
        self.snapshot(EditKind::Delete);
        let (start, end) = match self.sel_range() {
            Some(range) => range,
            None => {
                let chars = self.chars();
                let c = self.caret.get().min(chars.len());
                if c == if back { 0 } else { chars.len() } { return; }
                self.restyle(&chars);
                let whole = self.style.borrow().whole(c, back);
                whole.unwrap_or_else(|| {
                    let to = to(&chars, c);
                    (c.min(to), c.max(to))
                })
            }
        };
        self.replace_range(start, end, "", start);
    }

    pub(super) fn copy(&self) -> bool {
        let Some(text) = self.selected_text().filter(|_| !self.masked.get()) else { return false };
        match self.on_copy.borrow().as_ref() {
            Some(f) => crate::win::set_clipboard_text(&f(text)),
            None => crate::win::set_clipboard_text(&text),
        };
        true
    }

    fn cut(&self) -> bool {
        if !self.copy() {
            return false;
        }
        self.snapshot(EditKind::Clipboard);
        let (a, b) = self.sel_range().unwrap();
        self.replace_range(a, b, "", a);
        true
    }

    pub(super) fn move_caret(&self, n: usize) {
        self.hist_kind.set(EditKind::None);
        self.caret.set(self.clamp_caret(n));
        self.emit_caret();
    }

    fn move_extend(&self, n: usize, shift: bool) {
        if shift {
            if self.sel.get().is_none() {
                self.sel.set(Some(self.caret.get()));
            }
        } else {
            self.sel.set(None);
        }
        self.hist_kind.set(EditKind::None);
        self.caret.set(self.clamp_caret(n));
        self.emit_caret();
    }

    fn caret_at(&self, box_: &BoxStyle, x: i32, y: i32) -> usize {
        let r = box_.rect.get();
        let (px, py) = (box_.pad_x.get(), box_.pad_y.get());
        let chars = self.chars();
        let at = if self.multiline.get() {
            let ranges = self.wrapped.borrow();
            let dy = y - r.y - py;
            let li = (0..ranges.len()).rev().find(|li| self.line_box(*li).y <= dy).unwrap_or(0);
            self.char_at_x(&chars, ranges[li], x - r.x - px - self.line_box(li).x)
        } else {
            self.char_at_x(&chars, (0, chars.len()), x - r.x - px + self.scroll_x.get())
        };
        self.style.borrow().caret_near(at, 0, chars.len())
    }

    pub fn begin_drag(&self, box_: &BoxStyle, x: i32, y: i32, extend: bool) {
        focus(&self.key);
        let caret = self.caret_at(box_, x, y);
        if extend {
            if self.sel.get().is_none() {
                self.sel.set(Some(self.caret.get()));
            }
        } else {
            self.sel.set(Some(caret));
        }
        self.caret.set(caret);
        self.hist_kind.set(EditKind::None);
        self.emit_caret();
    }

    pub fn drag_to(&self, box_: &BoxStyle, x: i32, y: i32) {
        let caret = self.caret_at(box_, x, y);
        if caret != self.caret.get() {
            self.caret.set(caret);
            self.emit_caret();
        }
    }

    pub fn finish_drag(&self) {
        if self.sel_range().is_none() {
            self.sel.set(None);
            self.emit_caret();
        }
    }

    fn parts(&self, run: &[char], mut part: impl FnMut(&str, Option<Inline>)) {
        let inline = self.inline.borrow();
        let mut text = String::with_capacity(run.len());
        if self.masked.get() {
            const DOT: char = '\u{2022}';
            text.extend(run.iter().map(|_| DOT));
            return part(&text, None);
        }
        for &c in run {
            match inline.as_ref().and_then(|f| f(c)) {
                Some(item) => part(&std::mem::take(&mut text), Some(item)),
                None => text.push(c),
            }
        }
        part(&text, None);
    }

    pub(super) fn run_width(&self, run: &[char]) -> i32 {
        let mut width = 0;
        self.parts(run, |text, item| {
            if !text.is_empty() {
                width += self.measure(text).0;
            }
            width += item.map_or(0, |i| i.width);
        });
        width
    }

    fn restyle(&self, chars: &[char]) {
        let of = self.style_of.borrow();
        let Some(of) = of.as_ref() else { return };
        let caret = self.caret.get().min(chars.len());
        let other = self.sel.get().map_or(caret, |s| s.min(chars.len()));
        let ends = (caret.min(other), caret.max(other));
        if self.styled_for.borrow().as_ref().is_some_and(|(text, a, b)| (*a, *b) == ends && text == chars) {
            return;
        }
        let style = tracked(&self.style_listener, || of(chars, ends));
        *self.style.borrow_mut() = style;
        *self.styled_for.borrow_mut() = Some((chars.to_vec(), ends.0, ends.1));
        self.style_rev.set(self.style_rev.get() + 1);
    }

    fn look_measure(&self, text: &str, look: &RunLook) -> (i32, i32) {
        let (size, weight) = (look.size.unwrap_or(self.size.get()), look.weight.unwrap_or(self.weight.get()));
        crate::win::measure_text_face(text, size, weight, look.italic, false, look.face.unwrap_or(self.face.get()))
    }

    fn span_width(&self, chars: &[char], start: usize, end: usize) -> i32 {
        let end = end.min(chars.len());
        if start >= end {
            return 0;
        }
        let style = self.style.borrow();
        if style.runs.is_empty() {
            return self.run_width(&chars[start..end]);
        }
        let piece = |(a, b, run): (usize, usize, Option<&InputRun>)| match run.map(|r| (r, &r.show)) {
            None => self.run_width(&chars[a..b]),
            // What stands for them is there with the last of them.
            Some((run, RunShow::Stand { inline, .. })) => if b == run.end { inline.width } else { 0 },
            Some((run, RunShow::Look(look))) => {
                let mut width = look.pad * ((a == run.start) as i32 + (b == run.end) as i32);
                self.parts(&chars[a..b], |text, item| {
                    width += if text.is_empty() { 0 } else { self.look_measure(text, look).0 };
                    width += item.map_or(0, |i| i.width);
                });
                width
            }
        };
        style.pieces(start, end).map(piece).sum()
    }

    fn draw_span(&self, chars: &[char], (start, end): (usize, usize), (mut x, y): (i32, i32), h: i32, fg: u32) {
        let style = self.style.borrow();
        if style.runs.is_empty() {
            return self.draw_run(&chars[start..end], x, y, h, fg);
        }
        for (a, b, run) in style.pieces(start, end) {
            let width = self.span_width(chars, a, b);
            match run.map(|r| (r, &r.show)) {
                None => self.draw_run(&chars[a..b], x, y, h, fg),
                Some((_, RunShow::Stand { inline, .. })) => (inline.draw)(Rect { x, y, w: inline.width, h }),
                Some((run, RunShow::Look(look))) => {
                    if let Some((bg, radius)) = look.bg {
                        let tall = self.look_measure("Ag", look).1 + 1;
                        crate::raster::fill_rounded(Rect { x, y: y + (h - tall) / 2, w: width, h: tall }, bg, radius);
                    }
                    self.draw_look(&chars[a..b], x + if a == run.start { look.pad } else { 0 }, y, h, look, fg);
                }
            }
            x += width;
        }
    }

    fn draw_look(&self, run: &[char], mut x: i32, y: i32, h: i32, look: &RunLook, fg: u32) {
        let (size, weight) = (look.size.unwrap_or(self.size.get()), look.weight.unwrap_or(self.weight.get()));
        let (face, fg) = (look.face.unwrap_or(self.face.get()), look.fg.unwrap_or(fg));
        self.parts(run, |text, item| {
            if !text.is_empty() {
                let (w, th) = self.look_measure(text, look);
                crate::win::draw_text_face(text, x, y + (h - th) / 2, size, weight, look.italic, look.strike, face, fg);
                x += w;
            }
            if let Some(item) = item {
                (item.draw)(Rect { x, y, w: item.width, h });
                x += item.width;
            }
        });
    }

    fn line_box(&self, li: usize) -> LineBox {
        let lh = self.line_h();
        self.boxes.borrow().get(li).copied().unwrap_or(LineBox { x: 0, y: li as i32 * lh, h: lh })
    }

    fn keep_lines(&self, lines: Vec<(usize, usize)>) -> i32 {
        let (style, lh) = (self.style.borrow(), self.line_h());
        let mut boxes = self.boxes.borrow_mut();
        boxes.clear();
        let mut height = lines.len() as i32 * lh;
        if !style.blocks.is_empty() {
            *boxes = style.boxes(&lines, lh);
            height = style.height(&lines, &boxes);
        }
        *self.wrapped.borrow_mut() = lines;
        height
    }

    fn char_at_x(&self, chars: &[char], (s, e): (usize, usize), dx: i32) -> usize {
        if dx <= 0 || s == e {
            return s;
        }
        let (mut lo, mut hi) = (s, e);
        while lo < hi {
            let mid = lo + (hi - lo + 1) / 2;
            if self.span_width(chars, s, mid) <= dx { lo = mid } else { hi = mid - 1 }
        }
        if lo < e && self.span_width(chars, s, lo + 1) - dx < dx - self.span_width(chars, s, lo) {
            lo + 1
        } else {
            lo
        }
    }

    fn stand(&self, n: usize, way: i32) -> usize {
        let chars = self.chars();
        self.restyle(&chars);
        self.style.borrow().caret_near(n.min(chars.len()), way, chars.len())
    }

    fn select_around(&self, paragraph: bool) {
        let chars = self.chars();
        let at = self.clamp_caret(self.caret.get());
        let (start, end) = if paragraph {
            let start = chars[..at].iter().rposition(|c| *c == '\n').map_or(0, |i| i + 1);
            (start, chars[at..].iter().position(|c| *c == '\n').map_or(chars.len(), |i| at + i))
        } else {
            crate::styled::word_around(&chars, at)
        };
        self.sel.set(Some(start));
        self.caret.set(end);
        self.hist_kind.set(EditKind::None);
        self.emit_caret();
    }

    fn follow_caret(&self) {
        if !self.follow.take() || !focused(&self.key) {
            return;
        }
        let Some(me) = self.me.upgrade() else { return };
        crate::win::defer(move || {
            let node = &me.state;
            let lines = node.wrapped.borrow().len();
            let li = line_for(&node.wrapped.borrow(), node.clamp_caret(node.caret.get()));
            let line = node.line_box(li);
            let pad = me.box_.pad_y.get();
            // The first and the last line show the room around the text too.
            let top = if li == 0 { 0 } else { pad + line.y };
            let bottom = if li + 1 == lines { me.box_.rect.get().h } else { pad + line.y + line.h };
            Element::Leaf(me.clone()).scroll_span_into_view(top, bottom);
        });
    }

    fn draw_run(&self, run: &[char], x: i32, y: i32, h: i32, fg: u32) {
        let mut x = x;
        self.parts(run, |text, item| {
            if !text.is_empty() {
                let (w, th) = self.measure(text);
                crate::win::draw_text_face(text, x, y + (h - th) / 2, self.size.get(), self.weight.get(), false, false, self.face.get(), fg);
                x += w;
            }
            if let Some(item) = item {
                (item.draw)(Rect { x, y, w: item.width, h });
                x += item.width;
            }
        });
    }

    pub(super) fn line_h(&self) -> i32 {
        if self.line_height.get() > 0.0 {
            return self.line_height.get().round() as i32;
        }
        self.measure("Ag").1.max((self.size.get() as f32 * 1.35) as i32)
    }

    pub(super) fn wrap(&self, width: i32) -> Vec<(usize, usize)> {
        let chars = self.chars();
        self.restyle(&chars);
        if !self.multiline.get() || width <= 0 {
            return vec![(0, chars.len())];
        }
        let key = InputWrapKey { width, size: self.size.get(), weight: self.weight.get(), face: self.face.get() };
        if !self.style.borrow().is_empty() {
            let made_for = (key, self.style_rev.get());
            if let Some((_, _, lines)) = self.styled_wrap.borrow().as_ref().filter(|kept| (kept.0, kept.1) == made_for) {
                return lines.clone();
            }
            self.wrapped_from.set(Some(0));
            *self.wrap_cache.borrow_mut() = None;
            let lines = self.style.borrow().wrap(&chars, width, |a, b| self.span_width(&chars, a, b));
            *self.styled_wrap.borrow_mut() = Some((made_for.0, made_for.1, lines.clone()));
            return lines;
        }
        let mut cache = self.wrap_cache.borrow_mut();
        if let Some(last) = cache.as_ref().filter(|last| last.key == key && last.text == chars) {
            return last.lines.clone();
        }
        let measure = |text: &[char]| {
            #[cfg(test)]
            WRAP_MEASURES.with(|n| n.set(n.get() + 1));
            self.run_width(text)
        };
        let wrap = match cache.take() {
            Some(last) if last.key == key => last.rewrap(chars, width, measure),
            _ => InputWrap::new(key, chars, width, measure),
        };
        self.wrapped_from.set(Some(wrap.kept));
        let lines = wrap.lines.clone();
        *cache = Some(wrap);
        lines
    }

    fn grown(&self, content: i32) -> i32 {
        self.dragged_h.get().unwrap_or(content).clamp(self.auto_min.get(), self.auto_max.get())
    }

    fn grip_rect(&self, box_: &BoxStyle) -> Option<Rect> {
        let r = box_.rect.get();
        (self.resizable.get() && self.multiline.get() && !self.disabled.get())
            .then(|| Rect { x: r.x + r.w - GRIP, y: r.y + r.h - GRIP, w: GRIP, h: GRIP })
    }

    pub(crate) fn caret_rect(&self, box_: &BoxStyle) -> Rect {
        let r = box_.rect.get();
        let (x, y) = (r.x + box_.pad_x.get(), r.y + box_.pad_y.get());
        let chars = self.chars();
        let caret = self.clamp_caret(self.caret.get());
        if !self.multiline.get() {
            let h = self.size.get() + 2;
            return Rect { x: x + self.run_width(&chars[..caret]) - self.scroll_x.get(), y: r.y + (r.h - self.size.get()) / 2, w: 1, h };
        }
        let ranges = self.wrapped.borrow();
        if ranges.is_empty() {
            return Rect { x, y, w: 1, h: self.line_h() };
        }
        let li = line_for(&ranges, caret);
        let line = self.line_box(li);
        Rect { x: x + line.x + self.span_width(&chars, ranges[li].0, caret), y: y + line.y, w: 1, h: line.h }
    }

    pub fn layout_height_for(&self, box_: &BoxStyle, width: i32, h: Option<i32>) -> i32 {
        let inner = (width - box_.pad_h()).max(1);
        let lines = self.keep_lines(self.wrap(inner));
        let height = if let Some(h) = box_.h.get().or(h) {
            h
        } else if self.multiline.get() {
            self.grown(lines + box_.pad_v())
        } else {
            (self.measure("Ag").1 + box_.pad_v()).max(self.auto_min.get())
        };
        if focused(&self.key) {
            let len = self.char_count();
            let n = match caret_of(&self.key) {
                Some(usize::MAX) | None => len,
                Some(n) => n.min(len),
            };
            self.caret.set(n);
        }
        height
    }

    pub(crate) fn sync_wrap(&self, box_: &BoxStyle) -> Option<i32> {
        if !self.multiline.get() {
            return None;
        }
        let r = box_.rect.get();
        let inner = (r.w - box_.pad_h()).max(1);
        let lines = self.keep_lines(self.wrap(inner));
        if box_.h.get().is_some() {
            return None;
        }
        Some(self.grown(lines + box_.pad_v()))
    }

    pub fn paint(&self, box_: &BoxStyle, inherited_fg: u32) {
        let _ = self.sync_wrap(box_);
        let r = box_.rect.get();
        let fg = inherited_fg;
        self.paint_fg.set(fg);
        let own = look::within(box_);
        let sel_bg = look::or(self.sel_bg.get(), own.value);
        let is_focus = focused(&self.key);
        self.take_selection();
        let (px, py) = (box_.pad_x.get(), box_.pad_y.get());
        let lh = self.line_h();
        let ranges = self.wrapped.borrow();
        let chars = self.chars();
        let inner = Rect { x: r.x + px, y: r.y + py, w: (r.w - box_.pad_h()).max(1), h: (r.h - box_.pad_v()).max(1) };
        crate::win::push_clip(inner);
        let shown = crate::win::current_clip(inner);
        #[cfg(test)]
        let all = ALL_LINES.get();
        #[cfg(not(test))]
        let all = false;
        let reaches = |li: usize| {
            let line = self.line_box(li);
            let y0 = r.y + py + line.y;
            all || (y0 + line.h + lh > shown.y && y0 - lh < shown.y + shown.h)
        };
        self.draw_blocks(&ranges, (r.x + px, r.y + py, inner.w));
        if !self.multiline.get() {
            self.scroll_x.set(match self.align_offset(self.run_width(&chars), inner.w) {
                0 if is_focus => self.caret_scroll(&chars, inner.w),
                offset => -offset,
            });
        }
        if let Some((a, b)) = self.sel_range() {
            if self.multiline.get() {
                for (li, &(s, e)) in ranges.iter().enumerate() {
                    let (aa, bb) = (a.max(s), b.min(e));
                    if aa < bb && reaches(li) {
                        let line = self.line_box(li);
                        let x0 = self.span_width(&chars, s, aa);
                        let w = self.span_width(&chars, s, bb) - x0;
                        crate::raster::fill(Rect { x: r.x + px + line.x + x0, y: r.y + py + line.y, w, h: line.h }, sel_bg);
                    }
                }
            } else {
                let x0 = r.x + px - self.scroll_x.get() + self.run_width(&chars[..a]);
                let x1 = x0 + self.run_width(&chars[a..b]);
                let th = self.measure("Ag").1;
                let y0 = r.y + (r.h - th) / 2;
                crate::raster::fill(Rect { x: x0, y: y0, w: x1 - x0, h: th }, sel_bg);
            }
        }
        if chars.is_empty() {
            let placeholder = self.placeholder.borrow();
            let (tw, th) = self.measure(&placeholder);
            let ty = if self.multiline.get() { r.y + py + (lh - th) / 2 } else { r.y + (r.h - th) / 2 };
            let tx = r.x + px + if self.multiline.get() { 0 } else { self.align_offset(tw, inner.w) };
            crate::win::draw_text_face(&placeholder, tx, ty, self.size.get(), self.weight.get(), false, false, self.face.get(), look::or(self.placeholder_fg.get(), own.faint));
        } else if self.multiline.get() {
            for (li, &(s, e)) in ranges.iter().enumerate() {
                if !reaches(li) {
                    continue;
                }
                let line = self.line_box(li);
                self.draw_span(&chars, (s, e), (r.x + px + line.x, r.y + py + line.y), line.h, fg);
            }
        } else {
            self.draw_run(&chars, r.x + px - self.scroll_x.get(), r.y, r.h, fg);
        }
        if is_focus {
            let caret = self.clamp_caret(self.caret.get());
            if self.multiline.get() {
                let li = line_for(&ranges, caret);
                CARET_LINE.with(|l| *l.borrow_mut() = Some((self.key.clone(), li, ranges.len())));
                let (s, _) = ranges[li];
                let line = self.line_box(li);
                let cx = r.x + px + line.x + self.span_width(&chars, s, caret);
                let cy = r.y + py + line.y + 2;
                crate::raster::fill(Rect { x: cx, y: cy, w: 1, h: (line.h - 4).max(8) }, fg);
            } else {
                let cx = r.x + px + self.run_width(&chars[..caret]) - self.scroll_x.get();
                let cy = r.y + (r.h - self.size.get()) / 2;
                crate::raster::fill(Rect { x: cx, y: cy, w: 1, h: self.size.get() + 2 }, fg);
            }
        }
        crate::win::pop_clip();
        if let Some(grip) = self.grip_rect(box_) {
            // Chromium-style resize grip: two diagonal dark/light pixel lines inside the corner.
            let dot = |x: i32, y: i32, c: u32| crate::raster::fill_alpha(Rect { x: grip.x - 1 + x, y: grip.y - 1 + y, w: 1, h: 1 }, c, 0.6);
            for (top, long) in [(6, 7), (10, 3)] {
                for i in 0..long {
                    dot(12 - i, top + i, 0x000000);
                }
                for i in 0..long - 1 {
                    dot(12 - i, top + 1 + i, 0xffffff);
                }
            }
        }
    }

    fn draw_blocks(&self, lines: &[(usize, usize)], at: (i32, i32, i32)) {
        for block in &self.style.borrow().blocks {
            let Some(draw) = &block.draw else { continue };
            let within = |line: &(usize, usize)| block.start <= line.0 && line.0 <= block.end;
            let (Some(first), Some(last)) = (lines.iter().position(within), lines.iter().rposition(within)) else { continue };
            let end = self.line_box(last);
            let top = self.line_box(first).y - block.above;
            draw(Rect { x: at.0, y: at.1 + top, w: at.2, h: end.y + end.h + block.below - top });
        }
    }

    fn align_offset(&self, width: i32, avail: i32) -> i32 {
        // The caret after the last letter has its pixel too.
        let free = (avail - width - 1).max(0);
        match self.align.get() {
            TextAlign::Left => 0,
            TextAlign::Center => free / 2,
            TextAlign::Right => free,
        }
    }

    fn caret_scroll(&self, chars: &[char], avail: i32) -> i32 {
        let measure = |s: &[char]| self.run_width(s);
        let caret = self.clamp_caret(self.caret.get()).min(chars.len());
        caret_scroll_for(self.scroll_x.get(), measure(&chars[..caret]), measure(chars), avail)
    }

    fn take_selection(&self) {
        if SELECT_ALL.with(|s| s.borrow().as_deref() == Some(&*self.key)) {
            SELECT_ALL.with(|s| *s.borrow_mut() = None);
            self.sel.set(Some(0));
            self.caret.set(self.char_count());
            self.save_state();
        }
    }

    pub fn handle_char(&self, c: char) -> bool {
        if c.is_control() || self.disabled.get() {
            return false;
        }
        self.take_selection();
        if self.on_type.borrow().as_ref().is_some_and(|f| f(c)) {
            return true;
        }
        if self.char_count() >= self.max_len.get() {
            return true;
        }
        let mut buf = [0u8; 4];
        self.insert_str(c.encode_utf8(&mut buf), EditKind::Typing);
        true
    }

    pub fn handle_key(&self, vk: u32, ctrl: bool, shift: bool) -> bool {
        use crate::key;
        if self.disabled.get() {
            return false;
        }
        self.take_selection();
        match vk {
            key::ENTER => {
                if self.multiline.get() && (shift || (self.enter_newline.get() && !ctrl)) {
                    self.insert_str("\n", EditKind::Typing);
                    true
                } else if let Some(f) = self.on_submit.borrow().as_ref() {
                    f();
                    true
                } else {
                    false
                }
            }
            key::ESCAPE => {
                if let Some(f) = self.on_escape.borrow().as_ref() {
                    f();
                    true
                } else {
                    false
                }
            }
            key::BACKSPACE => {
                if ctrl { self.remove(true, crate::styled::word_back) } else { self.backspace() }
                true
            }
            key::DELETE => {
                if ctrl { self.remove(false, crate::styled::word_ahead) } else { self.delete() }
                true
            }
            key::LEFT | key::RIGHT => {
                let delta = if vk == key::LEFT { -1 } else { 1 };
                if !shift {
                    if let Some((a, b)) = self.sel_range() {
                        self.sel.set(None);
                        self.move_caret(if delta < 0 { a } else { b });
                        return true;
                    }
                }
                let caret = self.clamp_caret(self.caret.get());
                let n = match (ctrl, delta < 0) {
                    (true, true) => crate::styled::word_back(&self.chars(), caret),
                    (true, false) => crate::styled::word_ahead(&self.chars(), caret),
                    (false, _) => (caret as i32 + delta).max(0) as usize,
                };
                self.move_extend(self.stand(n, delta), shift);
                true
            }
            key::HOME | key::END => {
                let home = vk == key::HOME;
                let (first, last) = if ctrl || !self.multiline.get() {
                    (0, self.char_count())
                } else {
                    let ranges = self.wrapped.borrow();
                    ranges[line_for(&ranges, self.clamp_caret(self.caret.get()))]
                };
                // Toward the inside of the line when its edge is not a place to stand.
                let n = self.stand(if home { first } else { last }, if home { 1 } else { -1 });
                self.move_extend(n, shift);
                true
            }
            key::UP | key::DOWN => {
                if self.multiline.get() {
                    let chars = self.chars();
                    let caret = self.caret.get().min(chars.len());
                    let (n, x) = {
                        let ranges = self.wrapped.borrow();
                        let li = line_for(&ranges, caret);
                        let x = self.goal_x.get().unwrap_or_else(|| self.line_box(li).x + self.span_width(&chars, ranges[li].0, caret));
                        let to = if vk == key::UP { li.checked_sub(1) } else { Some(li + 1).filter(|l| *l < ranges.len()) };
                        let edge = if vk == key::UP { 0 } else { chars.len() };
                        (to.map_or(edge, |to| self.char_at_x(&chars, ranges[to], x - self.line_box(to).x)), x)
                    };
                    self.move_extend(self.stand(n, 0), shift);
                    self.goal_x.set(Some(x));
                }
                true
            }
            key::A if ctrl => {
                self.sel.set(Some(0));
                self.caret.set(self.char_count());
                self.hist_kind.set(EditKind::None);
                self.emit_caret();
                true
            }
            key::C if ctrl => {
                self.copy();
                true
            }
            key::X if ctrl => {
                self.cut();
                true
            }
            key::V if ctrl => {
                if let Some(s) = crate::win::clipboard_text() {
                    self.insert_str(&s, EditKind::Clipboard);
                }
                true
            }
            key::Z if ctrl => {
                if shift {
                    self.redo();
                } else {
                    self.undo();
                }
                true
            }
            key::Y if ctrl => {
                self.redo();
                true
            }
            _ => false,
        }
    }
}

impl InputWrap {
    pub(super) fn new(key: InputWrapKey, text: Vec<char>, width: i32, measure: impl FnMut(&[char]) -> i32) -> Self {
        let (mut lines, mut reach, mut far) = (Vec::new(), Vec::new(), 0usize);
        wrap_chars(&text, 0, width, measure, |line, read, _| {
            far = far.max(read);
            lines.push(line);
            reach.push(far);
            true
        });
        Self { key, text, lines, reach, kept: 0 }
    }

    /// Rewraps only lines affected by the edit, reusing unchanged prefix and re-synced suffix lines.
    pub(super) fn rewrap(mut self, text: Vec<char>, width: i32, measure: impl FnMut(&[char]) -> i32) -> Self {
        let (old_len, len) = (self.text.len(), text.len());
        let same = self.text.iter().zip(&text).take_while(|(a, b)| a == b).count();
        let tail = self.text[same..].iter().rev().zip(text[same..].iter().rev()).take_while(|(a, b)| a == b).count();
        // The last line read up to the end of the text, so it is never one of them.
        let kept = self.reach.partition_point(|&r| r < same);
        self.kept = kept;
        let old = |at: usize| {
            if at < len - tail {
                return None;
            }
            let was = at + old_len - len;
            self.lines[kept..].binary_search_by_key(&was, |line| line.0).ok().map(|i| kept + i)
        };
        let from = self.lines[kept].0;
        let mut far = if kept == 0 { 0 } else { self.reach[kept - 1] };
        let (mut lines, mut reach, mut resume) = (Vec::new(), Vec::new(), old(from));
        if resume.is_none() {
            wrap_chars(&text, from, width, measure, |line, read, next| {
                far = far.max(read);
                lines.push(line);
                reach.push(far);
                resume = next.and_then(&old);
                resume.is_none()
            });
        }
        if let Some(rest) = resume {
            let moved = |at: usize| at + len - old_len;
            // Old `reach` may overestimate here, which is safe (merely keeps fewer lines next rewrap).
            for (&(start, end), &read) in self.lines[rest..].iter().zip(&self.reach[rest..]) {
                far = far.max(moved(read));
                lines.push((moved(start), moved(end)));
                reach.push(far);
            }
        }
        self.lines.truncate(kept);
        self.reach.truncate(kept);
        self.lines.append(&mut lines);
        self.reach.append(&mut reach);
        self.text = text;
        self
    }
}

/// Wraps `chars` from line start `start`, calling `push(line_range, last_read, next_start)` until it returns false.
/// Each line depends only on chars from its start through `last_read`, enabling `InputWrap::rewrap`.
fn wrap_chars(
    chars: &[char],
    mut start: usize,
    width: i32,
    mut measure: impl FnMut(&[char]) -> i32,
    mut push: impl FnMut((usize, usize), usize, Option<usize>) -> bool,
) {
    let mut last_space: Option<usize> = None;
    let mut i = start;
    while i < chars.len() {
        if chars[i] == '\n' {
            if !push((start, i), i, Some(i + 1)) {
                return;
            }
            start = i + 1;
            i += 1;
            last_space = None;
            continue;
        }
        let w = measure(&chars[start..=i]);
        if w > width && i > start {
            let br = last_space.unwrap_or(i);
            let (line, next) = if br == start {
                ((start, i), i)
            } else {
                ((start, br), if chars[br] == ' ' { br + 1 } else { br })
            };
            if !push(line, i, Some(next)) {
                return;
            }
            start = next;
            i = start;
            last_space = None;
        } else {
            if chars[i] == ' ' {
                last_space = Some(i);
            }
            i += 1;
        }
    }
    push((start, chars.len()), chars.len(), None);
}


impl Leaf for InputNode {
    fn forget_measures(&self) {
        *self.wrap_cache.borrow_mut() = None;
        *self.styled_wrap.borrow_mut() = None;
        self.natural_w.set(None);
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn natural_width(&self, box_: &BoxStyle) -> i32 {
        let value = self.value.borrow();
        let placeholder = self.placeholder.borrow();
        let text: &str = if value.is_empty() { &placeholder } else { &value };
        let inner = self.run_width(&text.chars().collect::<Vec<_>>());
        let width = (inner + box_.pad_h() + box_.scrollbar_gutter.get())
            .min(box_.max_w.get().unwrap_or(i32::MAX));
        self.natural_w.set(Some(width));
        width
    }

    fn layout_height(&self, box_: &BoxStyle, width: i32, offered_h: Option<i32>) -> i32 {
        self.layout_height_for(box_, width, offered_h)
    }

    fn fills_width(&self) -> bool {
        true
    }

    fn fingerprint(&self, hash: &mut dyn std::hash::Hasher) -> bool {
        hash_with(
            |h| {
                self.value.borrow().hash(h);
                (
                    self.size.get(),
                    self.weight.get(),
                    self.face.get(),
                    self.caret.get(),
                    self.sel.get(),
                    self.scroll_x.get(),
                    self.style_rev.get(),
                )
                    .hash(h);
                (
                    focused(&self.key),
                    &*self.placeholder.borrow(),
                    self.multiline.get(),
                    self.placeholder_fg.get(),
                    self.focus_ring.get(),
                    self.sel_bg.get(),
                )
                    .hash(h);
            },
            hash,
        );
        true
    }

    fn paint(&self, box_: &BoxStyle, fg: u32) {
        InputNode::paint(self, box_, fg);
    }

    fn update(&self, box_: &BoxStyle, el: &Element, ctx: &mut UpdateCtx<'_>) -> bool {
        if self.version.get() == self.rendered.get() {
            return false;
        }
        self.sync_value();
        self.rendered.set(self.version.get());
        let r = box_.rect.get();
        // Skip re-measuring natural width when no layout depends on it.
        let width_changed = self
            .natural_w
            .get()
            .is_some_and(|old| !crate::layout::width_unasked(el) && crate::layout::natural_w(el) != old);
        let resized = width_changed || self.sync_wrap(box_).map(|h| h != r.h).unwrap_or(false);
        let kept = self.wrapped_from.take().unwrap_or(usize::MAX);
        let marked = self.top_mark();
        let from = kept.min(self.marked_line.replace(marked)).min(marked);
        let styled = !self.style.borrow().is_empty();
        self.follow_caret();
        if resized {
            ctx.relayout();
            return true;
        }
        ctx.damage(if self.multiline.get() && from > 0 && !styled {
            let lh = self.line_h();
            let top = (r.y + box_.pad_y.get() + from as i32 * lh - lh / 2).clamp(r.y, r.y + r.h);
            Rect { y: top, h: r.y + r.h - top, ..r }
        } else {
            r
        });
        false
    }

    fn focus_key(&self) -> Option<&str> {
        Some(&self.key)
    }

    fn focus_ring(&self) -> Option<Border> {
        focused(&self.key).then(|| Some(self.focus_ring.get().map_or((look::RING, look::AUTO), |color| (1, color))))
    }

    fn hover_cursor(&self, box_: &BoxStyle, x: i32, y: i32) -> Option<Cursor> {
        if self.grip_rect(box_).is_some_and(|grip| grip.contains(x, y)) {
            return Some(Cursor::NsResize);
        }
        Some(if self.disabled.get() { Cursor::Default } else { Cursor::Text })
    }

    fn pointer_down(&self, box_: &BoxStyle, x: i32, y: i32, shift: bool) -> PointerResult {
        if self.disabled.get() {
            return PointerResult::Handled;
        }
        if self.grip_rect(box_).is_some_and(|grip| grip.contains(x, y)) {
            let r = box_.rect.get();
            self.grip.set(Some(r.y + r.h - y));
            return PointerResult::Drag;
        }
        let (count, last) = self.presses.get();
        let before = (self.sel.get(), self.caret.get());
        self.begin_drag(box_, x, y, shift);
        let near = count > 1 || before.1 == self.caret.get();
        let again = !shift && near && last.is_some_and(|t| t.elapsed().as_millis() < 500);
        let count = if again { count + 1 } else { 1 };
        self.presses.set((count, Some(crate::clock::Instant::now())));
        if count > 1 {
            self.select_around(count > 2);
            return PointerResult::Handled;
        }
        if let Some(f) = box_.on_click.borrow().as_ref() {
            f();
        }
        PointerResult::Drag
    }

    fn pointer_drag(&self, box_: &BoxStyle, x: i32, y: i32) {
        if let Some(held) = self.grip.get() {
            let h = (y + held - box_.rect.get().y).clamp(self.auto_min.get().max(GRIP), self.auto_max.get().max(GRIP));
            if self.dragged_h.replace(Some(h)) != Some(h) {
                self.version.set(self.version.get() + 1);
                self.invalidate();
            }
            return;
        }
        self.drag_to(box_, x, y);
        crate::engine::repaint_rect(box_.rect.get());
    }

    fn pointer_up(&self, _box_: &BoxStyle) {
        if self.grip.take().is_some() {
            return;
        }
        self.finish_drag();
    }

    fn on_key(&self, _box_: &BoxStyle, vk: u32, ctrl: bool, shift: bool) -> bool {
        self.handle_key(vk, ctrl, shift)
    }

    fn on_char(&self, _box_: &BoxStyle, c: char) -> bool {
        self.handle_char(c)
    }

    fn set_font_size(&self, size: i32) -> bool {
        self.size.set(size);
        self.natural_w.set(None);
        true
    }
    fn set_font_weight(&self, weight: i32) -> bool {
        self.weight.set(weight);
        self.natural_w.set(None);
        true
    }
    fn set_font_face(&self, face: Face) -> bool {
        self.face.set(face);
        self.natural_w.set(None);
        true
    }
}


pub(crate) fn caret_scroll_for(scroll: i32, caret_x: i32, full: i32, avail: i32) -> i32 {
    let avail = avail.max(1);
    let mut s = scroll;
    if caret_x - s > avail - 1 {
        s = caret_x - avail + 1;
    }
    if caret_x < s {
        s = caret_x;
    }
    s.min((full + 1 - avail).max(0)).max(0)
}


pub fn input(key: &str, value: impl Into<InputValue>, placeholder: &str) -> Element {
    fn one(key: &str, value: InputValue, placeholder: &str) -> Element {
        let key = key.to_string();
        let (initial, source) = match value.into() {
            InputValue::Text(value) => (value, None),
            InputValue::Signal(source) => (source.get_untracked(), Some(source)),
        };
        let saved = INPUT_STATES.with(|m| m.borrow().get(&key).cloned());
        let (value, caret, sel, undo, redo, hist_kind, hist) = match saved {
            Some(s) if s.value == initial => (s.value, s.caret, s.sel, s.undo, s.redo, s.hist_kind, s.hist),
            _ => (initial, 0, None, Vec::new(), Vec::new(), EditKind::None, new_hist()),
        };
        let (el, node) = leaf_cyclic(|weak: &Weak<LeafNode<InputNode>>| {
            let again = weak.clone();
            let weak = weak.clone();
            (
                look::bar(12, 8),
                InputNode {
                    me: weak.clone(),
                    source,
                    listener: crate::engine::listener(move || {
                        if let Some(n) = weak.upgrade() {
                            crate::engine::invalidate_link(&n.box_.link);
                            n.state.version.set(n.state.version.get() + 1);
                        }
                    }),
                    key,
                    value: RefCell::new(value),
                    placeholder: RefCell::new(placeholder.to_string()),
                    inline: RefCell::new(None),
                    style_of: RefCell::new(None),
                    style_listener: crate::engine::listener(move || {
                        if let Some(n) = again.upgrade() {
                            *n.state.styled_for.borrow_mut() = None;
                            crate::engine::invalidate_link(&n.box_.link);
                            n.state.version.set(n.state.version.get() + 1);
                        }
                    }),
                    styled_for: RefCell::new(None),
                    style: RefCell::default(),
                    style_rev: Cell::new(0),
                    boxes: RefCell::default(),
                    follow: Cell::new(false),
                    goal_x: Cell::new(None),
                    presses: Cell::new((0, None)),
                    line_height: Cell::new(0.0),
                    natural_w: Cell::new(None),
                    multiline: Cell::new(false),
                    disabled: Cell::new(false),
                    enter_newline: Cell::new(false),
                    max_len: Cell::new(usize::MAX),
                    masked: Cell::new(false),
                    size: Cell::new(BASE_FONT),
                    weight: Cell::new(400),
                    face: Cell::new(Face::Ui),
                    paint_fg: Cell::new(0),
                    placeholder_fg: Cell::new(look::AUTO),
                    focus_ring: Cell::new(None),
                    auto_min: Cell::new(0),
                    auto_max: Cell::new(10_000),
                    resizable: Cell::new(false),
                    dragged_h: Cell::new(None),
                    grip: Cell::new(None),
                    on_change: RefCell::new(None),
                    changing: Cell::new(false),
                    on_type: RefCell::new(None),
                    on_copy: RefCell::new(None),
                    on_submit: RefCell::new(None),
                    on_escape: RefCell::new(None),
                    on_caret: RefCell::new(None),
                    caret: Cell::new(caret),
                    sel: Cell::new(sel),
                    sel_bg: Cell::new(look::AUTO),
                    undo: RefCell::new(undo),
                    redo: RefCell::new(redo),
                    hist_kind: Cell::new(hist_kind),
                    hist: Cell::new(hist),
                    wrapped_from: Cell::new(None),
                    marked_line: Cell::new(0),
                    wrapped: RefCell::new(vec![(0, 0)]),
                    wrap_cache: RefCell::new(None),
                    styled_wrap: RefCell::new(None),
                    scroll_x: Cell::new(0),
                    align: Cell::new(TextAlign::Left),
                    version: Cell::new(0),
                    rendered: Cell::new(0),
                },
            )
        });
        if let Some(source) = source {
            tracked(&node.state.listener, || source.with(|_| ()));
        }
        el
    }
    one(key, value.into(), placeholder)
}
