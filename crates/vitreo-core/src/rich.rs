//! Styled text: one leaf holding many runs (a markdown paragraph, a highlighted code line).
//!
//! A run that leaves a property unset inherits the element's: `.font_size`, `.font_weight`,
//! `.font_face` and the painted color (`.color`, or the inherited foreground). `rich_text`
//! re-runs its closure when the signals it reads change, so theme colors cost one
//! subscription per element instead of one element and one binding per word or token.

use std::cell::{Cell, Ref, RefCell};
use std::hash::Hash;
use std::rc::{Rc, Weak};

use crate::element::{Cursor, Element, WhiteSpace};
use crate::leaf::{leaf_cyclic, Leaf, LeafNode, PointerResult, UpdateCtx};
use crate::signal::{tracked, Listener};
use crate::style::BoxStyle;
use crate::{Face, Rect};

/// One styled run of [`rich`] / [`rich_text`].
#[derive(Clone)]
pub struct Span {
    text: String,
    style: RunStyle,
    link: Option<Rc<dyn Fn()>>,
}

#[derive(Clone, Copy, PartialEq, Default)]
struct RunStyle {
    color: Option<u32>,
    size: Option<i32>,
    weight: Option<i32>,
    face: Option<Face>,
    italic: bool,
    strike: bool,
    underline: bool,
    nowrap: bool,
    chip: Option<Chip>,
}

#[derive(Clone, Copy, PartialEq)]
struct Chip {
    background: u32,
    border: Option<u32>,
    radius: i32,
    pad_x: i32,
}

impl Span {
    pub fn new(text: impl Into<String>) -> Self {
        Span { text: text.into(), style: RunStyle::default(), link: None }
    }

    pub fn color(mut self, color: u32) -> Self {
        self.style.color = Some(color);
        self
    }

    pub fn size(mut self, size: i32) -> Self {
        self.style.size = Some(size);
        self
    }

    pub fn weight(mut self, weight: i32) -> Self {
        self.style.weight = Some(weight);
        self
    }

    pub fn face(mut self, face: Face) -> Self {
        self.style.face = Some(face);
        self
    }

    pub fn mono(self) -> Self {
        self.face(Face::Mono)
    }

    pub fn italic(mut self) -> Self {
        self.style.italic = true;
        self
    }

    pub fn strike(mut self) -> Self {
        self.style.strike = true;
        self
    }

    /// A line under the run, in its color, where the font puts its underline (ANSI 4, links).
    pub fn underline(mut self) -> Self {
        self.style.underline = true;
        self
    }

    /// The run stays whole: it never breaks across lines, and its spaces are neither dropped
    /// at a line's ends nor a place to wrap (a token of code, a word that must stay together).
    pub fn nowrap(mut self) -> Self {
        self.style.nowrap = true;
        self
    }

    /// An inline-code pill: `background`, an optional 1px `border`, corner `radius` and
    /// `pad_x` pixels on each side. The run never breaks across lines.
    pub fn chip(mut self, background: u32, border: Option<u32>, radius: i32, pad_x: i32) -> Self {
        self.style.chip = Some(Chip { background, border, radius: radius.max(0), pad_x: pad_x.max(0) });
        self
    }

    /// A link: pointer cursor over the run, `f` on click.
    pub fn on_click(mut self, f: impl Fn() + 'static) -> Self {
        self.link = Some(Rc::new(f));
        self
    }
}

type Link = Rc<dyn Fn()>;

/// How many of a node's styles a new run looks among for its own.
const INTERNED: usize = 32;

/// A run inside the flattened text (`end` is a byte offset, `style` its entry in `Runs::styles`).
struct Run {
    end: usize,
    style: usize,
}

/// Flattened runs with interned styles/links to share common token styles.
struct Runs {
    runs: Vec<Run>,
    styles: Vec<(RunStyle, Option<Link>)>,
}

impl Runs {
    fn len(&self) -> usize {
        self.runs.len()
    }

    fn style(&self, run: usize) -> &RunStyle {
        &self.styles[self.runs[run].style].0
    }

    fn link(&self, run: usize) -> Option<&Link> {
        self.styles[self.runs[run].style].1.as_ref()
    }

    fn iter(&self) -> impl Iterator<Item = (usize, &RunStyle, Option<&Link>)> + '_ {
        self.runs.iter().map(move |r| {
            let (style, link) = &self.styles[r.style];
            (r.end, style, link.as_ref())
        })
    }

    // Search only the first `INTERNED` styles to avoid O(n^2) interning with many unique links.
    fn intern(&mut self, style: RunStyle, link: Option<Link>) -> usize {
        let held = self.styles.iter().take(INTERNED).position(|(s, l)| {
            *s == style
                && match (l, &link) {
                    (None, None) => true,
                    (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                    _ => false,
                }
        });
        held.unwrap_or_else(|| {
            self.styles.push((style, link));
            self.styles.len() - 1
        })
    }
}

struct Piece {
    run: usize,
    start: usize,
    end: usize,
    x: i32,
    w: i32,
    /// Glyph top below the line top (runs of different sizes are centered in the line).
    dy: i32,
}

struct Line {
    y: i32,
    h: i32,
    w: i32,
    pieces: Vec<Piece>,
    /// Ended by `\n` (copied as a newline) rather than wrapped.
    hard: bool,
    /// Spaces were dropped where the line wrapped (copied as one space).
    gap: bool,
}

impl Line {
    fn joint(&self) -> Option<char> {
        if self.hard { Some('\n') } else if self.gap { Some(' ') } else { None }
    }
}

pub struct RichNode {
    text: RefCell<String>,
    runs: RefCell<Runs>,
    run: RefCell<Option<Box<dyn FnMut() -> Vec<Span>>>>,
    listener: Option<Listener>,
    version: Cell<u64>,
    rendered: Cell<u64>,
    size: Cell<i32>,
    weight: Cell<i32>,
    face: Cell<Face>,
    pub(crate) white_space: Cell<WhiteSpace>,
    pub(crate) css_line: Cell<i32>,
    lines: RefCell<Vec<Line>>,
    /// Inner width the cached `lines` were wrapped for (`None` = not laid out).
    laid_out: Cell<Option<i32>>,
    natural: Cell<Option<i32>>,
    /// Unwrapped lines cached from `natural_width` for reuse when nothing wraps.
    unwrapped: RefCell<Option<Vec<Line>>>,
    /// Cached token widths, populated lazily on the first width-constrained layout.
    widths: RefCell<Vec<i32>>,
    pub(crate) sel: Cell<Option<(usize, usize, u32)>>,
}

#[cfg(test)]
thread_local! {
    static LAID: Cell<u64> = const { Cell::new(0) };
    static MEASURED: Cell<u64> = const { Cell::new(0) };
}

/// Static styled text.
pub fn rich(spans: Vec<Span>) -> Element {
    rich_node(spans, None)
}

/// Styled text rebuilt when the signals read by `f` change. A change that leaves the box as it
/// was (new colors, or runs that still fit it) is painted again without a relayout.
pub fn rich_text(f: impl FnMut() -> Vec<Span> + 'static) -> Element {
    rich_node(Vec::new(), Some(Box::new(f)))
}

fn rich_node(spans: Vec<Span>, run: Option<Box<dyn FnMut() -> Vec<Span>>>) -> Element {
    let (el, node) = leaf_cyclic(|weak: &Weak<LeafNode<RichNode>>| {
        let listener = run.as_ref().map(|_| {
            let weak = weak.clone();
            crate::engine::listener(move || {
                if let Some(n) = weak.upgrade() {
                    crate::engine::invalidate_link(&n.box_.link);
                    n.state.version.set(n.state.version.get() + 1);
                }
            })
        });
        let (text, runs) = flatten(spans);
        let node = RichNode {
            text: RefCell::new(text),
            runs: RefCell::new(runs),
            run: RefCell::new(run),
            listener,
            version: Cell::new(0),
            rendered: Cell::new(0),
            size: Cell::new(crate::element::BASE_FONT),
            weight: Cell::new(400),
            face: Cell::new(Face::Ui),
            white_space: Cell::new(WhiteSpace::Normal),
            css_line: Cell::new(0),
            lines: RefCell::new(Vec::new()),
            laid_out: Cell::new(None),
            natural: Cell::new(None),
            unwrapped: RefCell::new(None),
            widths: RefCell::new(Vec::new()),
            sel: Cell::new(None),
        };
        (BoxStyle::default(), node)
    });
    if let Some(listener) = &node.state.listener {
        let spans = tracked(listener, || node.state.run.borrow_mut().as_mut().unwrap()());
        node.state.set_spans(spans);
    }
    el
}

fn flatten(spans: Vec<Span>) -> (String, Runs) {
    let mut text = String::with_capacity(spans.iter().map(|s| s.text.len()).sum());
    let mut runs = Runs { runs: Vec::with_capacity(spans.len()), styles: Vec::new() };
    for span in spans {
        if span.text.is_empty() {
            continue;
        }
        text.push_str(&span.text);
        let style = runs.intern(span.style, span.link);
        runs.runs.push(Run { end: text.len(), style });
    }
    text.shrink_to_fit();
    runs.runs.shrink_to_fit();
    runs.styles.shrink_to_fit();
    (text, runs)
}

fn same_metrics(a: &RunStyle, b: &RunStyle) -> bool {
    a.size == b.size && a.weight == b.weight && a.face == b.face && a.italic == b.italic
        && a.strike == b.strike && a.nowrap == b.nowrap && a.chip.map(|c| c.pad_x) == b.chip.map(|c| c.pad_x)
}

fn whole(style: &RunStyle) -> bool {
    style.nowrap || style.chip.is_some()
}

/// `(run, start, end, kind)` where kind 0 = word, 1 = spaces, 2 = newline.
type Token = (usize, usize, usize, u8);

fn tokens(text: &str, runs: &Runs) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut start = 0;
    for (i, (end, style, _)) in runs.iter().enumerate() {
        let s = &text[start..end];
        if whole(style) {
            tokens.push((i, start, end, 0));
        } else {
            let mut at = start;
            let mut kind = None;
            for (offset, c) in s.char_indices() {
                let k = if c == '\n' { 2 } else if c.is_whitespace() { 1 } else { 0 };
                if kind != Some(k) || k == 2 || (k == 0 && crate::layout::hyphen_break(s, offset)) {
                    if let Some(prev) = kind {
                        tokens.push((i, at, start + offset, prev));
                    }
                    at = start + offset;
                    kind = Some(k);
                }
            }
            if let Some(prev) = kind {
                tokens.push((i, at, end, prev));
            }
        }
        start = end;
    }
    tokens
}

#[derive(Clone, Copy, PartialEq)]
struct Metrics {
    size: i32,
    weight: i32,
    italic: bool,
    strike: bool,
    face: Face,
}

/// Aligns consecutive ASCII monospace runs to a shared character grid to avoid cumulative rounding drift.
#[derive(Default)]
struct Grid {
    size: i32,
    x: i32,
    chars: usize,
    advance: f32,
}

impl Grid {
    fn place(&mut self, m: &Metrics, chip: bool, s: &str, x: i32) -> Option<(i32, i32)> {
        if m.face != Face::Mono || chip || !s.bytes().all(|b| (0x20..0x7f).contains(&b)) {
            *self = Grid::default();
            return None;
        }
        if self.size != m.size {
            *self = Grid { size: m.size, x, chars: 0, advance: Self::advance(m) };
        }
        let left = self.x + (self.advance * self.chars as f32).round() as i32;
        self.chars += s.len();
        // Short of the next pixel by less than the advance is known to: no new pixel for that.
        let right = self.x + (self.advance * self.chars as f32 - 0.05).ceil() as i32;
        Some((left, right - left))
    }

    /// One character's width, from a text long enough for its rounding not to count.
    fn advance(m: &Metrics) -> f32 {
        const ZEROS: [u8; 512] = [b'0'; 512];
        RichNode::measure(m, std::str::from_utf8(&ZEROS).unwrap_or_default()).0 as f32 / ZEROS.len() as f32
    }
}

impl RichNode {
    pub(crate) fn said(&self) -> String {
        self.text.borrow().clone()
    }

    /// Replaces the runs; returns whether the layout can change (otherwise only paint).
    fn set_spans(&self, spans: Vec<Span>) -> Option<bool> {
        let (text, runs) = flatten(spans);
        let unchanged_text = *self.text.borrow() == text;
        let old = self.runs.borrow();
        let same_layout = unchanged_text
            && old.len() == runs.len()
            && old.iter().zip(runs.iter()).all(|(a, b)| a.0 == b.0 && same_metrics(a.1, b.1));
        let same_paint = same_layout
            && old.iter().zip(runs.iter()).all(|(a, b)| a.1 == b.1 && a.2.is_some() == b.2.is_some());
        drop(old);
        *self.runs.borrow_mut() = runs;
        if same_paint {
            return None;
        }
        *self.text.borrow_mut() = text;
        if !same_layout {
            self.invalidate();
        }
        Some(!same_layout)
    }

    fn invalidate(&self) {
        self.laid_out.set(None);
        self.natural.set(None);
        *self.unwrapped.borrow_mut() = None;
        self.widths.borrow_mut().clear();
    }

    fn metrics(&self, style: &RunStyle) -> Metrics {
        Metrics {
            size: style.size.unwrap_or(self.size.get()),
            weight: style.weight.unwrap_or(self.weight.get()),
            italic: style.italic,
            strike: style.strike,
            face: style.face.unwrap_or(self.face.get()),
        }
    }

    fn measure(m: &Metrics, s: &str) -> (i32, i32) {
        #[cfg(test)]
        MEASURED.with(|n| n.set(n.get() + 1));
        crate::win::measure_text_face(s, m.size, m.weight, m.italic, m.strike, m.face)
    }

    fn pad(style: &RunStyle) -> i32 {
        style.chip.map_or(0, |c| c.pad_x)
    }

    fn glyph_height(heights: &mut Vec<(Metrics, i32)>, m: Metrics) -> i32 {
        if let Some((_, h)) = heights.iter().find(|(k, _)| *k == m) {
            return *h;
        }
        let h = Self::measure(&m, "Ag").1;
        heights.push((m, h));
        h
    }

    fn line_height(&self, heights: &mut Vec<(Metrics, i32)>, m: Metrics) -> i32 {
        match self.css_line.get() {
            css if css > 0 => css,
            _ => Self::glyph_height(heights, m),
        }
    }

    fn token_widths(&self, text: &str, runs: &Runs, tokens: &[Token]) -> Ref<'_, Vec<i32>> {
        let measured = !self.widths.borrow().is_empty();
        if !measured {
            let widths: Vec<i32> = tokens
                .iter()
                .map(|&(run, a, b, kind)| {
                    if kind == 2 {
                        return 0;
                    }
                    let style = runs.style(run);
                    Self::measure(&self.metrics(style), &text[a..b]).0 + 2 * Self::pad(style)
                })
                .collect();
            *self.widths.borrow_mut() = widths;
        }
        let widths = self.widths.borrow();
        debug_assert_eq!(widths.len(), tokens.len());
        widths
    }

    /// Whether laying out at `limit` would break only at `\n`, matching `layout`'s wrap condition.
    fn fits(&self, limit: i32) -> bool {
        let text = self.text.borrow();
        let runs = self.runs.borrow();
        let tokens = tokens(&text, &runs);
        let widths = self.token_widths(&text, &runs, &tokens);
        let mut x = 0;
        let mut solid = false;
        for (&(_, _, _, kind), &w) in tokens.iter().zip(widths.iter()) {
            if kind == 2 {
                x = 0;
                solid = false;
                continue;
            }
            if kind == 0 && solid && x + w > limit {
                return false;
            }
            x += w;
            // Spaces are the only tokens `layout` counts as blank.
            solid |= kind == 0;
        }
        true
    }

    fn layout(&self, width: Option<i32>) -> Vec<Line> {
        #[cfg(test)]
        LAID.with(|n| n.set(n.get() + 1));
        let text = self.text.borrow();
        let runs = self.runs.borrow();
        let mut heights = Vec::new();
        let base = self.metrics(&RunStyle::default());
        let tokens = tokens(&text, &runs);
        // Without a width nothing breaks but at `\n`, so no token is measured alone.
        let widths = width.map(|_| self.token_widths(&text, &runs, &tokens));
        let mut lines = Vec::new();
        let mut current: Vec<(usize, usize, usize)> = Vec::new();
        let mut x = 0;
        let blank = |&(run, a, b): &(usize, usize, usize)| !whole(runs.style(run)) && text[a..b].trim().is_empty();
        let finish = |current: &mut Vec<(usize, usize, usize)>, hard: bool, lines: &mut Vec<Line>, heights: &mut Vec<(Metrics, i32)>| {
            let mut gap = false;
            while current.len() > 1 && current.last().is_some_and(blank) {
                current.pop();
                gap = true;
            }
            let mut pieces: Vec<Piece> = Vec::new();
            for &(run, a, b) in current.iter() {
                match pieces.last_mut() {
                    Some(p) if p.run == run && p.end == a && runs.style(run).chip.is_none() => p.end = b,
                    _ => pieces.push(Piece { run, start: a, end: b, x: 0, w: 0, dy: 0 }),
                }
            }
            let mut px = 0;
            let mut grid = Grid::default();
            let mut h = if pieces.is_empty() { self.line_height(heights, base) } else { 0 };
            for p in pieces.iter_mut() {
                let style = runs.style(p.run);
                let m = self.metrics(style);
                (p.x, p.w) = grid.place(&m, style.chip.is_some(), &text[p.start..p.end], px).unwrap_or_else(|| {
                    (px, Self::measure(&m, &text[p.start..p.end]).0 + 2 * Self::pad(style))
                });
                p.dy = Self::glyph_height(heights, m);
                px = p.x + p.w;
                h = h.max(self.line_height(heights, m));
            }
            for p in pieces.iter_mut() {
                p.dy = (h - p.dy) / 2;
            }
            let y = lines.last().map_or(0, |l: &Line| l.y + l.h);
            lines.push(Line { y, h, w: px, pieces, hard, gap });
            current.clear();
        };
        for (i, &(run, a, b, kind)) in tokens.iter().enumerate() {
            if kind == 2 {
                finish(&mut current, true, &mut lines, &mut heights);
                x = 0;
                continue;
            }
            let w = widths.as_ref().map_or(0, |widths| widths[i]);
            if kind == 1 && current.is_empty() && !lines.is_empty() && !lines.last().unwrap().hard {
                lines.last_mut().unwrap().gap = true;
                continue;
            }
            if kind == 0 && width.is_some_and(|limit| x + w > limit) && !current.iter().all(blank) {
                finish(&mut current, false, &mut lines, &mut heights);
                x = 0;
            }
            current.push((run, a, b));
            x += w;
        }
        // A trailing newline ends the last line rather than opening an empty one.
        if !current.is_empty() || lines.is_empty() {
            finish(&mut current, true, &mut lines, &mut heights);
        }
        if let Some(last) = lines.last_mut() {
            last.hard = false;
            last.gap = false;
        }
        lines
    }

    fn inner_width(box_: &BoxStyle, width: i32) -> i32 {
        (width - box_.pad_h() - box_.scrollbar_gutter.get()).max(0)
    }

    fn ensure_layout(&self, inner: i32) {
        let wrap = self.white_space.get() == WhiteSpace::Normal;
        let key = if wrap { inner } else { -1 };
        if self.laid_out.get() != Some(key) {
            // Sum of integer token widths can exceed natural width; don't wrap if natural width fits.
            let roomy = !wrap || self.natural.get().is_some_and(|w| w <= inner);
            let kept = self.unwrapped.take().filter(|_| roomy || self.fits(inner));
            *self.lines.borrow_mut() = kept.unwrap_or_else(|| self.layout((!roomy).then_some(inner)));
            self.laid_out.set(Some(key));
        }
    }

    fn natural_height(&self, box_: &BoxStyle, width: i32) -> i32 {
        self.ensure_layout(Self::inner_width(box_, width));
        self.lines.borrow().last().map_or(0, |l| l.y + l.h) + box_.pad_v()
    }

    /// Whether updated runs still fit `r` (avoiding relayout); populates new lines for `r` when true.
    fn keeps_box(&self, box_: &BoxStyle, el: &Element, r: Rect, width_before: Option<i32>, height_before: Option<i32>) -> bool {
        let (fixed_w, fixed_h) = (box_.w.get().is_some(), box_.h.get().is_some());
        if self.white_space.get() != WhiteSpace::Normal {
            // Unwrapped lines have width-independent layout; widest line is natural width.
            let height_after = self.natural_height(box_, r.w);
            self.natural.set(Some(self.lines.borrow().iter().map(|l| l.w).max().unwrap_or(0)));
            let width_kept = fixed_w || width_before == Some(self.natural_width(box_));
            return width_kept && (fixed_h || height_before == Some(height_after));
        }
        // Unfixed wrapping width stays capped by parent (`caps_to_parent`) while natural width >= `r.w`.
        let width_kept = fixed_w
            || width_before.is_some_and(|before| {
                r.w > box_.min_w.get().unwrap_or(0) && r.w < before && self.natural_width(box_) >= r.w
            });
        if !width_kept || !crate::layout::width_unasked(el) {
            return false;
        }
        let height_after = self.natural_height(box_, r.w);
        let clamp = |h: i32| h.min(box_.max_h.get().unwrap_or(i32::MAX)).max(box_.min_h.get().unwrap_or(0)).max(0);
        fixed_h || height_before.is_some_and(|before| clamp(before) == r.h && clamp(height_after) == r.h)
    }

    fn line_text(&self, line: &Line) -> String {
        let text = self.text.borrow();
        line.pieces.iter().map(|p| &text[p.start..p.end]).collect()
    }

    fn prefix_width(&self, line: &Line, chars: usize) -> i32 {
        let text = self.text.borrow();
        let runs = self.runs.borrow();
        let mut left = chars;
        for p in &line.pieces {
            let s = &text[p.start..p.end];
            let n = s.chars().count();
            if left >= n {
                left -= n;
                if left == 0 {
                    return p.x + p.w;
                }
                continue;
            }
            let end = s.char_indices().nth(left).map_or(s.len(), |(i, _)| i);
            let style = runs.style(p.run);
            let inside = if end == 0 { 0 } else { Self::measure(&self.metrics(style), &s[..end]).0 };
            return p.x + Self::pad(style) + inside;
        }
        line.w
    }

    fn char_at(&self, line: &Line, dx: i32) -> usize {
        let n = self.line_text(line).chars().count();
        if dx <= 0 || n == 0 {
            return 0;
        }
        let (mut lo, mut hi) = (0usize, n);
        while lo < hi {
            let mid = (lo + hi + 1) / 2;
            if self.prefix_width(line, mid) <= dx { lo = mid } else { hi = mid - 1 }
        }
        if lo < n && self.prefix_width(line, lo + 1) - dx < dx - self.prefix_width(line, lo) { lo + 1 } else { lo }
    }

    fn line_x(&self, box_: &BoxStyle) -> i32 {
        box_.content_rect().x
    }

    pub(crate) fn sel_len(&self, _box_: &BoxStyle) -> usize {
        let lines = self.lines.borrow();
        lines.iter().map(|l| self.line_text(l).chars().count() + usize::from(l.joint().is_some())).sum()
    }

    pub(crate) fn offset_at(&self, box_: &BoxStyle, x: i32, y: i32) -> usize {
        let top = box_.content_rect().y;
        let lines = self.lines.borrow();
        let mut start = 0;
        for (i, line) in lines.iter().enumerate() {
            if y < top + line.y + line.h || i + 1 == lines.len() {
                return start + self.char_at(line, x - self.line_x(box_));
            }
            start += self.line_text(line).chars().count() + usize::from(line.joint().is_some());
        }
        0
    }

    fn flat(&self) -> Vec<char> {
        let lines = self.lines.borrow();
        let mut out = Vec::new();
        for line in lines.iter() {
            out.extend(self.line_text(line).chars());
            out.extend(line.joint());
        }
        out
    }

    pub(crate) fn sel_text(&self, _box_: &BoxStyle, a: usize, b: usize) -> String {
        self.flat().into_iter().skip(a).take(b.saturating_sub(a)).collect()
    }

    pub(crate) fn word_at(&self, _box_: &BoxStyle, offset: usize) -> (usize, usize) {
        crate::select::word_range(&self.flat(), offset)
    }

    fn line_chars(&self, line: &Line) -> usize {
        let text = self.text.borrow();
        line.pieces.iter().map(|p| text[p.start..p.end].chars().count()).sum()
    }

    fn for_each_range_rect(&self, box_: &BoxStyle, a: usize, b: usize, trailing_space: bool, mut emit: impl FnMut(Rect)) {
        let r = box_.content_rect();
        let mut start = 0;
        for line in self.lines.borrow().iter() {
            let end = start + self.line_chars(line);
            let joint = usize::from(line.joint().is_some());
            let (lo, hi) = (a.max(start), b.min(end));
            let trailing = trailing_space && joint == 1 && b > end && a <= end;
            if lo < hi || trailing {
                let x0 = r.x + self.prefix_width(line, lo.min(end) - start);
                let mut x1 = r.x + self.prefix_width(line, hi.max(lo) - start);
                if trailing {
                    x1 += 3;
                }
                emit(Rect { x: x0, y: r.y + line.y, w: x1 - x0, h: line.h });
            }
            start = end + joint;
        }
    }

    pub(crate) fn range_rects(&self, box_: &BoxStyle, a: usize, b: usize) -> Vec<Rect> {
        let mut out = Vec::new();
        self.for_each_range_rect(box_, a, b, false, |rect| out.push(rect));
        out
    }

    fn paint_selection(&self, box_: &BoxStyle) {
        let Some((a, b, color)) = self.sel.get().filter(|(a, b, _)| a < b) else { return };
        self.for_each_range_rect(box_, a, b, true, |rect| crate::raster::fill_alpha(rect, color, 0.4));
    }

    fn link_at(&self, box_: &BoxStyle, x: i32, y: i32) -> Option<Rc<dyn Fn()>> {
        let r = box_.content_rect();
        let runs = self.runs.borrow();
        let lines = self.lines.borrow();
        let line = lines.iter().find(|l| y >= r.y + l.y && y < r.y + l.y + l.h)?;
        let piece = line.pieces.iter().find(|p| x >= r.x + p.x && x < r.x + p.x + p.w)?;
        runs.link(piece.run).cloned()
    }
}

impl Leaf for RichNode {
    fn forget_measures(&self) {
        self.invalidate();
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn caps_to_parent(&self) -> bool {
        self.white_space.get() == WhiteSpace::Normal
    }

    fn natural_width(&self, box_: &BoxStyle) -> i32 {
        let inner = match self.natural.get() {
            Some(w) => w,
            None => {
                let lines = self.layout(None);
                let w = lines.iter().map(|l| l.w).max().unwrap_or(0);
                if self.laid_out.get().is_none() {
                    *self.unwrapped.borrow_mut() = Some(lines);
                }
                self.natural.set(Some(w));
                w
            }
        };
        inner + box_.pad_h() + box_.scrollbar_gutter.get()
    }

    fn layout_height(&self, box_: &BoxStyle, width: i32, offered_h: Option<i32>) -> i32 {
        let natural = self.natural_height(box_, width);
        box_.h.get().or(offered_h).unwrap_or(natural).max(0)
    }

    fn fingerprint(&self, hash: &mut dyn std::hash::Hasher) -> bool {
        crate::element::hash_with(
            |h| {
                self.text.borrow().hash(h);
                for (end, s, _) in self.runs.borrow().iter() {
                    (end, s.color, s.size, s.weight, s.face, s.italic, s.strike, s.nowrap).hash(h);
                    s.chip.map(|c| (c.background, c.border, c.radius, c.pad_x)).hash(h);
                    if s.underline {
                        1u8.hash(h);
                    }
                }
                (self.size.get(), self.weight.get(), self.face.get(), self.white_space.get() as u8).hash(h);
                self.sel.get().hash(h);
            },
            hash,
        );
        true
    }

    fn paint(&self, box_: &BoxStyle, fg: u32) {
        let r = box_.content_rect();
        self.ensure_layout((r.w - box_.scrollbar_gutter.get()).max(0));
        let ink = crate::find::ink();
        if ink.is_none() { self.paint_selection(box_); }
        let text = self.text.borrow();
        let runs = self.runs.borrow();
        let clip = box_.rect.get();
        let shown = crate::win::current_clip(clip);
        for line in self.lines.borrow().iter() {
            let top = r.y + line.y;
            if top >= clip.y + clip.h || top + line.h <= clip.y {
                continue;
            }
            let reach = line.h + self.size.get();
            #[cfg(test)]
            let all = crate::element::ALL_LINES.get();
            #[cfg(not(test))]
            let all = false;
            if !all && (top + line.h + reach <= shown.y || top - reach >= shown.y + shown.h) {
                continue;
            }
            for p in &line.pieces {
                let style = runs.style(p.run);
                let m = self.metrics(style);
                let s = &text[p.start..p.end];
                let y = top + p.dy;
                let mut x = r.x + p.x;
                if let Some(chip) = style.chip {
                    if ink.is_none() {
                        let pill = Rect { x, y: y - 1, w: p.w, h: line.h - 2 * p.dy + 2 };
                        crate::raster::fill_rounded(pill, chip.background, chip.radius);
                        if let Some(border) = chip.border {
                            crate::raster::stroke_rounded(pill, border, chip.radius, 1);
                        }
                    }
                    x += chip.pad_x;
                }
                let color = ink.or(style.color).unwrap_or(fg);
                crate::win::draw_text_in(s, x, y, m.size, m.weight, m.italic, m.strike, m.face, 0.0, color, Some(clip));
                if style.underline {
                    let (top, thick) = crate::win::underline_metrics(m.size, m.weight, m.italic, m.face);
                    let w = p.w - 2 * Self::pad(style);
                    let line = Rect { x, y: y + top, w, h: thick }.intersect(clip);
                    if line.w > 0 && line.h > 0 {
                        crate::raster::fill(line, color);
                    }
                }
            }
        }
        self.rendered.set(self.version.get());
    }

    fn update(&self, box_: &BoxStyle, el: &Element, ctx: &mut UpdateCtx<'_>) -> bool {
        if self.version.get() == self.rendered.get() {
            return false;
        }
        self.rendered.set(self.version.get());
        let Some(listener) = &self.listener else { return false };
        let spans = tracked(listener, || self.run.borrow_mut().as_mut().unwrap()());
        let r = box_.rect.get();
        // Snapshot pre-update natural dimensions before `set_spans` replaces the runs.
        let width_before = self.natural.get().map(|_| self.natural_width(box_));
        let height_before = self.laid_out.get().map(|_| self.natural_height(box_, r.w));
        match self.set_spans(spans) {
            None => false,
            Some(false) => {
                ctx.damage(r.inflate(1));
                false
            }
            Some(true) => {
                ctx.damage(r.inflate(1));
                if self.keeps_box(box_, el, r, width_before, height_before) {
                    return false;
                }
                ctx.relayout();
                true
            }
        }
    }

    fn hover_cursor(&self, box_: &BoxStyle, x: i32, y: i32) -> Option<Cursor> {
        self.link_at(box_, x, y).map(|_| Cursor::Pointer)
    }

    fn pointer_down(&self, box_: &BoxStyle, x: i32, y: i32, _shift: bool) -> PointerResult {
        match self.link_at(box_, x, y) {
            Some(link) => {
                link();
                PointerResult::Handled
            }
            None => PointerResult::Ignored,
        }
    }

    fn set_font_size(&self, size: i32) -> bool {
        self.size.set(size);
        self.invalidate();
        true
    }

    fn set_font_weight(&self, weight: i32) -> bool {
        self.weight.set(weight);
        self.invalidate();
        true
    }

    fn set_font_face(&self, face: Face) -> bool {
        self.face.set(face);
        self.invalidate();
        true
    }
}

impl RichNode {
    pub(crate) fn over_link(&self, box_: &BoxStyle, x: i32, y: i32) -> bool {
        self.link_at(box_, x, y).is_some()
    }

    pub(crate) fn set_wrap(&self, white_space: Option<WhiteSpace>, line: Option<i32>) {
        if let Some(value) = white_space {
            self.white_space.set(value);
        }
        if let Some(value) = line {
            self.css_line.set(value);
        }
        self.invalidate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signal;

    fn node(el: &Element) -> Rc<LeafNode<dyn Leaf>> {
        match el {
            Element::Leaf(leaf) => leaf.clone(),
            _ => unreachable!(),
        }
    }

    fn state(el: &Element) -> &RichNode {
        let Element::Leaf(leaf) = el else { unreachable!() };
        leaf.state.as_any().downcast_ref::<RichNode>().unwrap()
    }

    /// Records each node's holder, as mounting does: `layout::width_unasked` walks them.
    fn adopt(el: &Element) {
        if let Element::Container(c) = el {
            for (i, child) in c.children.borrow().iter().enumerate() {
                child.link().slot.set(i as u32);
                child.link().adopt(el);
                adopt(child);
            }
        }
    }

    fn update(el: &Element) -> (bool, Vec<Rect>) {
        let Element::Leaf(leaf) = el else { unreachable!() };
        let (mut damage, mut relayout, mut repaint) = (crate::damage::Damage::new(), false, Vec::new());
        let mut ctx = UpdateCtx { damage: &mut damage, relayout: &mut relayout, repaint_after_layout: &mut repaint, el };
        if leaf.state.update(&leaf.box_, el, &mut ctx) {
            let mut child = el.clone();
            while let Some(holder) = child.link().parent() {
                if let Element::Container(c) = &holder {
                    // Asked before its caches go, as the pass asks it: whether its natural width
                    // was asked for is part of the answer.
                    let keeps = crate::layout::is_boundary(&holder);
                    c.child_changed(child.link().slot.get() as usize);
                    c.layout_key.set(None);
                    c.natural_w.set(None);
                    c.natural_h.set(None);
                    if keeps {
                        crate::engine::note_boundary(c);
                        break;
                    }
                }
                child = holder;
            }
        }
        (relayout, damage.rects)
    }

    type Seen = (String, i32, i32, i32, bool, bool, Vec<(usize, usize, usize, i32, i32, i32)>);

    fn seen(n: &RichNode, lines: &[Line]) -> Vec<Seen> {
        lines
            .iter()
            .map(|l| {
                let pieces: Vec<_> = l.pieces.iter().map(|p| (p.run, p.start, p.end, p.x, p.w, p.dy)).collect();
                (n.line_text(l), l.y, l.h, l.w, l.hard, l.gap, pieces)
            })
            .collect()
    }

    fn lines_of(el: &Element) -> Vec<Seen> {
        let n = state(el);
        let lines = seen(n, &n.lines.borrow());
        lines
    }

    /// Uncached reference layout measuring every token.
    fn oracle(n: &RichNode, width: Option<i32>) -> Vec<Line> {
        let runs: Vec<(usize, RunStyle)> = n.runs.borrow().iter().map(|(end, style, _)| (end, *style)).collect();
        oracle_of(n, &n.text.borrow(), &runs, width)
    }

    fn oracle_of(n: &RichNode, text: &str, runs: &[(usize, RunStyle)], width: Option<i32>) -> Vec<Line> {
        let mut heights = Vec::new();
        let base = n.metrics(&RunStyle::default());
        let mut tokens: Vec<(usize, usize, usize, u8)> = Vec::new();
        let mut start = 0;
        for (i, &(end, style)) in runs.iter().enumerate() {
            let s = &text[start..end];
            if whole(&style) {
                tokens.push((i, start, end, 0));
            } else {
                let mut at = start;
                let mut kind = None;
                for (offset, c) in s.char_indices() {
                    let k = if c == '\n' { 2 } else if c.is_whitespace() { 1 } else { 0 };
                    if kind != Some(k) || k == 2 || (k == 0 && crate::layout::hyphen_break(s, offset)) {
                        if let Some(prev) = kind {
                            tokens.push((i, at, start + offset, prev));
                        }
                        at = start + offset;
                        kind = Some(k);
                    }
                }
                if let Some(prev) = kind {
                    tokens.push((i, at, end, prev));
                }
            }
            start = end;
        }
        let mut lines = Vec::new();
        let mut current: Vec<(usize, usize, usize)> = Vec::new();
        let mut x = 0;
        let blank = |&(run, a, b): &(usize, usize, usize)| !whole(&runs[run].1) && text[a..b].trim().is_empty();
        let finish = |current: &mut Vec<(usize, usize, usize)>, hard: bool, lines: &mut Vec<Line>, heights: &mut Vec<(Metrics, i32)>| {
            let mut gap = false;
            while current.len() > 1 && current.last().is_some_and(blank) {
                current.pop();
                gap = true;
            }
            let mut pieces: Vec<Piece> = Vec::new();
            for &(run, a, b) in current.iter() {
                match pieces.last_mut() {
                    Some(p) if p.run == run && p.end == a && runs[run].1.chip.is_none() => p.end = b,
                    _ => pieces.push(Piece { run, start: a, end: b, x: 0, w: 0, dy: 0 }),
                }
            }
            let mut px = 0;
            let mut grid = Grid::default();
            let mut h = if pieces.is_empty() { n.line_height(heights, base) } else { 0 };
            for p in pieces.iter_mut() {
                let style = &runs[p.run].1;
                let m = n.metrics(style);
                (p.x, p.w) = grid.place(&m, style.chip.is_some(), &text[p.start..p.end], px).unwrap_or_else(|| {
                    (px, RichNode::measure(&m, &text[p.start..p.end]).0 + 2 * RichNode::pad(style))
                });
                p.dy = RichNode::glyph_height(heights, m);
                px = p.x + p.w;
                h = h.max(n.line_height(heights, m));
            }
            for p in pieces.iter_mut() {
                p.dy = (h - p.dy) / 2;
            }
            let y = lines.last().map_or(0, |l: &Line| l.y + l.h);
            lines.push(Line { y, h, w: px, pieces, hard, gap });
            current.clear();
        };
        for (run, a, b, kind) in tokens {
            if kind == 2 {
                finish(&mut current, true, &mut lines, &mut heights);
                x = 0;
                continue;
            }
            let style = &runs[run].1;
            let w = RichNode::measure(&n.metrics(style), &text[a..b]).0 + 2 * RichNode::pad(style);
            if kind == 1 && current.is_empty() && !lines.is_empty() && !lines.last().unwrap().hard {
                lines.last_mut().unwrap().gap = true;
                continue;
            }
            if kind == 0 && width.is_some_and(|limit| x + w > limit) && !current.iter().all(blank) {
                finish(&mut current, false, &mut lines, &mut heights);
                x = 0;
            }
            current.push((run, a, b));
            x += w;
        }
        if !current.is_empty() || lines.is_empty() {
            finish(&mut current, true, &mut lines, &mut heights);
        }
        if let Some(last) = lines.last_mut() {
            last.hard = false;
            last.gap = false;
        }
        lines
    }

    fn agrees(n: &RichNode, what: &str) {
        let unwrapped = oracle(n, None);
        if let Some(key) = n.laid_out.get() {
            let expected = oracle(n, (key >= 0).then_some(key));
            assert_eq!(seen(n, &n.lines.borrow()), seen(n, &expected), "lines, {what}");
        }
        if let Some(kept) = n.unwrapped.borrow().as_ref() {
            assert_eq!(seen(n, kept), seen(n, &unwrapped), "lines kept, {what}");
        }
        if let Some(w) = n.natural.get() {
            assert_eq!(w, unwrapped.iter().map(|l| l.w).max().unwrap_or(0), "natural width, {what}");
        }
        let widths = n.widths.borrow();
        if !widths.is_empty() {
            let text = n.text.borrow();
            let runs = n.runs.borrow();
            let measured: Vec<i32> = tokens(&text, &runs)
                .iter()
                .map(|&(run, a, b, kind)| {
                    let style = runs.style(run);
                    if kind == 2 { 0 } else { RichNode::measure(&n.metrics(style), &text[a..b]).0 + 2 * RichNode::pad(style) }
                })
                .collect();
            assert_eq!(*widths, measured, "token widths, {what}");
        }
    }

    fn run_text(random: &mut impl FnMut(u32) -> u32) -> String {
        match random(6) {
            0 => String::new(),
            1 => " ".repeat(1 + random(4) as usize),
            2 => "\n".to_string(),
            3 => {
                let mut text = words(random);
                text.push('\n');
                text.push_str(&" ".repeat(random(3) as usize));
                text
            }
            _ => words(random),
        }
    }

    fn natural(el: &Element) -> i32 {
        state(el).natural_width(&node(el).box_)
    }

    fn rects(el: &Element, out: &mut Vec<Rect>) {
        out.push(el.rect());
        if let Element::Container(c) = el {
            for child in c.children.borrow().iter() {
                rects(child, out);
            }
        }
    }

    fn held(el: Element, width: i32) -> Element {
        crate::column([crate::column([el, crate::canvas(10, 5, |_| {})]).width(width)])
    }

    fn spans(runs: &[(String, u8)]) -> Vec<Span> {
        runs.iter()
            .map(|(text, code)| {
                let code = *code;
                let mut span = Span::new(text.as_str());
                if code & 1 != 0 {
                    span = span.size(if code & 2 != 0 { 24 } else { 12 });
                }
                if code & 4 != 0 {
                    span = span.weight(600);
                }
                if code & 8 != 0 {
                    span = span.mono();
                }
                if code & 16 != 0 {
                    span = span.nowrap();
                }
                if code & 32 != 0 {
                    span = span.chip(7, Some(8), 3, 2);
                }
                if code & 64 != 0 {
                    span = span.color(9);
                }
                if code & 128 != 0 {
                    span = span.on_click(|| {});
                }
                span
            })
            .collect()
    }

    fn words(random: &mut impl FnMut(u32) -> u32) -> String {
        let mut out = String::new();
        for _ in 0..1 + random(3) {
            if random(6) == 0 {
                out.push('\n');
            }
            for _ in 0..1 + random(5) {
                out.push(if random(8) == 0 { '-' } else { (b'a' + random(4) as u8) as char });
            }
            out.push(' ');
        }
        if random(2) == 0 {
            out.pop();
        }
        out
    }

    fn change(runs: &mut Vec<(String, u8)>, random: &mut impl FnMut(u32) -> u32) {
        if runs.iter().map(|(text, _)| text.len()).sum::<usize>() > 120 {
            *runs = vec![(words(random), 0)];
            return;
        }
        let at = random(runs.len() as u32) as usize;
        match random(10) {
            0..=3 => runs.last_mut().unwrap().0.push_str(&words(random)),
            4 | 5 => {
                let text = &mut runs[at].0;
                if let Some(i) = text.rfind(|c: char| c.is_ascii_lowercase()) {
                    text.replace_range(i..i + 1, ["a", "b", "c", "d"][random(4) as usize]);
                }
            }
            6 => runs[at].1 = random(256) as u8,
            7 => runs.push((words(random), random(256) as u8)),
            8 if runs.len() > 1 => {
                runs.remove(at);
            }
            _ => {
                let text = &mut runs[at].0;
                let keep = text.len() - random(text.len() as u32 + 1) as usize;
                text.truncate(keep);
            }
        }
    }

    type Build = fn(Element) -> Element;

    fn lcg(mut seed: u32) -> impl FnMut(u32) -> u32 {
        move |below| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) % below
        }
    }

    fn line_texts(n: &RichNode) -> Vec<String> {
        n.lines.borrow().iter().map(|l| n.line_text(l)).collect()
    }

    fn same_link(a: Option<&Link>, b: Option<&Link>) -> bool {
        match (a, b) {
            (None, None) => true,
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    #[test]
    fn runs_share_lines_and_wrap_at_spaces() {
        let el = rich(vec![Span::new("hello "), Span::new("bold").weight(600), Span::new(" world again")])
            .font_size(10);
        crate::layout::layout_root(&crate::column([el.clone()]).width(70), 70, 100, 0);
        let n = state(&el);
        // 5 px per char: "hello bold world" is 80 px > 70.
        assert_eq!(line_texts(n), vec!["hello bold", "world again"]);
        {
            let lines = n.lines.borrow();
            assert_eq!(lines[0].pieces.len(), 2);
            assert_eq!((lines[0].pieces[1].x, lines[0].pieces[1].w), (30, 20));
        }
        assert_eq!(el.rect().h, 20);
        assert_eq!(n.sel_text(&node(&el).box_, 0, 22), "hello bold world again");
    }

    #[test]
    fn an_underlined_run_paints_a_line_under_itself_only() {
        crate::render::record::start_for_test([200, 100]);
        let el = rich(vec![Span::new("ab "), Span::new("cd").underline().color(0x112233)]).font_size(10);
        crate::layout::layout_root(&el, 200, 100, 0);
        let leaf = node(&el);
        crate::render::record::take_shown();
        leaf.state.paint(&leaf.box_, 0xFFFFFF);
        let shown = crate::render::record::take_shown();
        let lines: Vec<&String> = shown.iter().filter(|s| !s.starts_with("text")).collect();
        assert_eq!(lines.len(), 1, "{shown:?}");
        // "ab " is 15 px at 5 px per char; "cd" is 10 px; 11 px below the top at size 10.
        let (top, thick) = crate::win::underline_metrics(10, 400, false, crate::Face::Ui);
        assert_eq!((top, thick), (11, 1));
        let line = lines[0];
        assert!(line.contains("x: 15.0") && line.contains("w: 10.0") && line.contains("y: 11.0"), "{line}");
        crate::render::record::stop();
    }

    #[test]
    fn nowrap_keeps_one_line_and_newlines_break_hard() {
        let el = rich(vec![Span::new("fn ").color(1), Span::new("main").color(2), Span::new("()\nend")])
            .font_size(10)
            .white_space(WhiteSpace::NoWrap);
        crate::layout::layout_root(&el, 20, 100, 0);
        let n = state(&el);
        assert_eq!(line_texts(n), vec!["fn main()", "end"]);
        assert_eq!(n.sel_text(&node(&el).box_, 0, 13), "fn main()\nend");
        assert_eq!(n.natural_width(&node(&el).box_), 45);
    }

    #[test]
    fn runs_kept_whole_wrap_only_between_them_and_copy_as_written() {
        // Tokens of a line of code, 5 px per char: 12 + 8 + 9 chars against 110 px.
        let code = || vec![Span::new("    let x = ").nowrap(), Span::new("buffer  ").nowrap(), Span::new(".iter(1);").nowrap()];
        let el = rich(code()).font_size(10);
        crate::layout::layout_root(&crate::column([el.clone()]).width(110), 110, 100, 0);
        let n = state(&el);
        assert_eq!(line_texts(n), vec!["    let x = buffer  ", ".iter(1);"], "no break at the spaces inside a run, none dropped");
        assert_eq!(n.lines.borrow()[0].pieces[1].x, 60);
        assert_eq!(n.sel_len(&node(&el).box_), 29);
        assert_eq!(n.sel_text(&node(&el).box_, 0, 29), "    let x = buffer  .iter(1);", "a wrap that dropped nothing adds nothing");

        let el = rich(vec![Span::new("    let x = "), Span::new("buffer  "), Span::new(".iter(1);")]).font_size(10);
        crate::layout::layout_root(&crate::column([el.clone()]).width(110), 110, 100, 0);
        let n = state(&el);
        assert_eq!(line_texts(n), vec!["    let x = buffer", ".iter(1);"]);
        assert_eq!(n.sel_text(&node(&el).box_, 0, 40), "    let x = buffer .iter(1);");
    }

    #[test]
    fn a_run_kept_whole_that_is_all_spaces_still_counts_as_what_the_line_holds() {
        let el = rich(vec![Span::new("    ").nowrap(), Span::new("abcdefgh").nowrap()]).font_size(10);
        crate::layout::layout_root(&crate::column([el.clone()]).width(50), 50, 100, 0);
        assert_eq!(line_texts(state(&el)), vec!["    ", "abcdefgh"]);
    }

    #[test]
    fn color_only_changes_skip_relayout() {
        let theme = signal(1u32);
        let el = rich_text(move || vec![Span::new("a "), Span::new("b").color(theme.get())]);
        let n = state(&el);
        assert_eq!(n.runs.borrow().style(1).color, Some(1));
        assert_eq!(n.set_spans(vec![Span::new("a "), Span::new("b").color(2)]), Some(false));
        assert_eq!(n.set_spans(vec![Span::new("a "), Span::new("b").color(2)]), None);
        assert_eq!(n.set_spans(vec![Span::new("a "), Span::new("b").weight(700)]), Some(true));
        theme.set(3);
        assert_ne!(n.version.get(), n.rendered.get(), "the closure's signal schedules an update");
    }

    #[test]
    fn chips_pad_their_run_and_links_are_hit() {
        let clicked = signal(false);
        let el = rich(vec![
            Span::new("see "),
            Span::new("x").chip(0, Some(1), 4, 3),
            Span::new(" docs").on_click(move || clicked.set(true)),
        ])
        .font_size(10);
        crate::layout::layout_root(&el, 200, 40, 0);
        let n = state(&el);
        let leaf = node(&el);
        let lines = n.lines.borrow();
        assert_eq!((lines[0].pieces[1].x, lines[0].pieces[1].w), (20, 11));
        drop(lines);
        assert!(n.over_link(&leaf.box_, 40, 2));
        assert!(!n.over_link(&leaf.box_, 5, 2));
        assert_eq!(n.pointer_down(&leaf.box_, 40, 2, false), PointerResult::Handled);
        assert!(clicked.get());
        assert_eq!(n.offset_at(&leaf.box_, 26, 2), 5);
    }

    #[test]
    fn wrapped_runs_that_change_within_their_box_are_painted_again_and_not_laid_out() {
        // At size 20 a char is 10 px wide and a line 20 px tall: three lines of two chars in a
        // column 45 wide.
        let value = signal("aa bb cc".to_string());
        let para = rich_text(move || vec![Span::new(value.get())]).font_size(20);
        let under = crate::canvas(10, 5, |_| {});
        let tree = crate::column([crate::column([para.clone(), under.clone()]).width(45)]);
        adopt(&tree);
        crate::layout::layout_root(&tree, 200, 100, 0);
        let laid = para.rect();
        assert_eq!((laid.w, laid.h), (45, 60));
        let step = |s: &str| {
            value.set(s.to_string());
            let asked = update(&para);
            crate::layout::layout_root(&tree, 200, 100, 0);
            asked
        };
        assert_eq!(step("aa bb cd"), (false, vec![laid.inflate(1)]));
        assert_eq!(para.rect(), laid);
        assert_eq!(lines_of(&para)[2].0, "cd", "the new lines are there for painting");
        assert!(step("aa bb cc dd").0);
        assert_eq!((para.rect().h, under.rect().y), (80, 80));
        assert!(step("aa").0);
        assert_eq!((para.rect().w, para.rect().h), (20, 20));

        let value = signal("aa bb cc".to_string());
        let para = rich_text(move || vec![Span::new(value.get())]).font_size(20);
        let tree = crate::column([crate::row([para.clone(), crate::canvas(10, 5, |_| {})]).width(55)]);
        adopt(&tree);
        crate::layout::layout_root(&tree, 200, 100, 0);
        value.set("aa bb cd".to_string());
        assert!(update(&para).0);
    }

    #[test]
    fn runs_of_a_fixed_size_and_runs_that_do_not_wrap_keep_their_box_while_it_holds_them() {
        let value = signal("aa bb cc".to_string());
        let para = rich_text(move || vec![Span::new(value.get())]).font_size(20).width(45);
        let tree = crate::column([para.clone()]);
        adopt(&tree);
        crate::layout::layout_root(&tree, 200, 100, 0);
        assert_eq!((para.rect().w, para.rect().h), (45, 60));
        value.set("aa bb cd".to_string());
        assert!(!update(&para).0);
        value.set("aa".to_string());
        assert!(update(&para).0);
        crate::layout::layout_root(&tree, 200, 100, 0);
        assert_eq!((para.rect().w, para.rect().h), (45, 20));

        let value = signal("aa bb cc".to_string());
        let para = rich_text(move || vec![Span::new(value.get())]).font_size(20).height(30);
        let tree = crate::column([crate::column([para.clone()]).width(45)]);
        adopt(&tree);
        crate::layout::layout_root(&tree, 200, 100, 0);
        assert_eq!((para.rect().w, para.rect().h), (45, 30));
        value.set("aa bb cc dd ee".to_string());
        assert!(!update(&para).0);
        assert_eq!(lines_of(&para).len(), 5);
        value.set("a".to_string());
        assert!(update(&para).0, "narrower than the column");

        let value = signal("let x".to_string());
        let line = rich_text(move || vec![Span::new(value.get())]).font_size(20).white_space(WhiteSpace::NoWrap);
        let tree = crate::column([crate::row([line.clone(), crate::canvas(10, 5, |_| {})])]);
        adopt(&tree);
        crate::layout::layout_root(&tree, 200, 100, 0);
        let laid = line.rect();
        assert_eq!((laid.w, laid.h), (50, 20));
        value.set("let y".to_string());
        assert_eq!(update(&line), (false, vec![laid.inflate(1)]));
        value.set("let xy".to_string());
        assert!(update(&line).0, "wider");
        crate::layout::layout_root(&tree, 200, 100, 0);
        value.set("let xy\nz".to_string());
        assert!(update(&line).0, "taller");
        crate::layout::layout_root(&tree, 200, 100, 0);
        assert_eq!((line.rect().w, line.rect().h), (60, 40));

        let value = signal("let x".to_string());
        let line = rich_text(move || vec![Span::new(value.get())]).font_size(20).white_space(WhiteSpace::NoWrap).width(40);
        let tree = crate::column([line.clone()]);
        adopt(&tree);
        crate::layout::layout_root(&tree, 200, 100, 0);
        value.set("let xyz".to_string());
        assert!(!update(&line).0);
        value.set("let\nxyz".to_string());
        assert!(update(&line).0);
    }

    #[test]
    fn runs_that_keep_their_box_stand_as_the_same_runs_laid_out_whole() {
        let mut random = lcg(0x2545_F491);
        let cases: [(Build, Build, bool); 7] = [
            (|el| el.font_size(16).padding(3), |el| held(el, 90), true),
            (|el| el.font_size(16).line_height(22).min_height(30).max_height(120), |el| held(el, 70), true),
            (|el| el.font_size(16).min_width(24).max_width(64), |el| held(el, 100), true),
            (|el| el.font_size(16).width(60), |el| held(el, 100), true),
            (|el| el.font_size(16).height(40), |el| held(el, 80), true),
            (|el| el.font_size(16).white_space(WhiteSpace::NoWrap), |el| held(el, 80), true),
            // In a row, how wide the runs would be on their own sizes them: always laid out.
            (|el| el.font_size(16), |el| crate::column([crate::row([el, crate::canvas(10, 5, |_| {})]).width(90)]), false),
        ];
        let all = |tree: &Element| {
            let mut out = Vec::new();
            rects(tree, &mut out);
            out
        };
        for (case, (style, holder, keeps)) in cases.into_iter().enumerate() {
            let runs = signal(vec![(words(&mut random), 0u8)]);
            let el = style(rich_text(move || spans(&runs.get())));
            let tree = holder(el.clone());
            adopt(&tree);
            crate::layout::layout_root(&tree, 200, 300, 0);
            let mut kept = 0;
            for step in 0..300 {
                let mut next = runs.get();
                change(&mut next, &mut random);
                runs.set(next.clone());
                let before = lines_of(&el);
                let (relayout, damage) = update(&el);
                if relayout {
                    crate::layout::layout_root(&tree, 200, 300, 0);
                } else {
                    let changed = lines_of(&el) != before;
                    kept += usize::from(changed);
                    assert!((damage.is_empty() && !changed) || damage == vec![el.rect().inflate(1)], "case {case}, step {step}");
                }
                let fresh = style(rich(spans(&next)));
                let fresh_tree = holder(fresh.clone());
                crate::layout::layout_root(&fresh_tree, 200, 300, 0);
                assert_eq!(all(&tree), all(&fresh_tree), "case {case}, step {step}: {next:?}");
                assert_eq!(lines_of(&el), lines_of(&fresh), "case {case}, step {step}: {next:?}");
                assert_eq!(natural(&el), natural(&fresh), "case {case}, step {step}: {next:?}");
            }
            assert_eq!(kept > 0, keeps, "case {case}: {kept} changes kept the box");
        }
    }

    #[test]
    fn lines_kept_from_one_layout_for_the_next_are_the_lines_laid_out_afresh() {
        let mut random = lcg(0x6A09_E667);
        let modes = [WhiteSpace::Normal, WhiteSpace::NoWrap];
        for case in 0..80 {
            let mut runs = Vec::new();
            for _ in 0..1 + random(4) {
                runs.push((run_text(&mut random), random(256) as u8));
            }
            let el = rich(spans(&runs)).font_size(16).padding(random(3) as i32);
            let leaf = node(&el);
            let (n, box_) = (state(&el), &leaf.box_);
            n.set_wrap(Some(modes[random(2) as usize]), None);
            for step in 0..60 {
                match random(12) {
                    0 | 1 => change(&mut runs, &mut random),
                    2 => {
                        let at = random(runs.len() as u32) as usize;
                        runs[at].1 = random(256) as u8;
                    }
                    3 => runs.push((run_text(&mut random), random(256) as u8)),
                    4 => {
                        n.set_font_size([10, 16, 24][random(3) as usize]);
                    }
                    5 => {
                        n.set_font_weight([400, 600][random(2) as usize]);
                    }
                    6 => {
                        n.set_font_face([Face::Ui, Face::Mono][random(2) as usize]);
                    }
                    7 => n.set_wrap(Some(modes[random(2) as usize]), Some([0, 18, 30][random(3) as usize])),
                    _ => {}
                }
                n.set_spans(spans(&runs));
                let wrap = n.white_space.get() == WhiteSpace::Normal;
                let widest = oracle(n, None).iter().map(|l| l.w).max().unwrap_or(0);
                let outer = |inner: i32| inner + box_.pad_h() + box_.scrollbar_gutter.get();
                let width = match random(5) {
                    0 => outer(1),
                    1 => random(200) as i32,
                    2 => 10_000,
                    _ => outer(widest + random(3) as i32 - 1),
                };
                let inner = RichNode::inner_width(box_, width);
                let what = format!("case {case}, step {step}, width {width}, wrap {wrap}: {runs:?}");
                match random(3) {
                    0 => assert_eq!(n.natural_width(box_), outer(widest), "{what}"),
                    call => {
                        let lines = oracle(n, wrap.then_some(inner));
                        let tall = lines.last().map_or(0, |l| l.y + l.h) + box_.pad_v();
                        let h = if call == 1 { n.natural_height(box_, width) } else { n.layout_height(box_, width, None) };
                        assert_eq!(h, tall, "{what}");
                        assert_eq!(n.laid_out.get(), Some(if wrap { inner } else { -1 }), "{what}");
                    }
                }
                agrees(n, &what);
            }
        }
    }

    #[test]
    fn lines_that_do_not_wrap_or_that_fit_are_laid_out_once() {
        let counts = || (LAID.with(Cell::get), MEASURED.with(Cell::get));
        let since = |(laid, measured): (u64, u64)| {
            let (now_laid, now_measured) = counts();
            (now_laid - laid, now_measured - measured)
        };

        let el = rich(vec![Span::new("fn ").color(1), Span::new("main").color(2), Span::new("()\nend")])
            .font_size(10)
            .white_space(WhiteSpace::NoWrap);
        let leaf = node(&el);
        let n = state(&el);
        let start = counts();
        assert_eq!(n.natural_width(&leaf.box_), 45);
        assert_eq!(n.natural_height(&leaf.box_, 20), 20);
        assert_eq!(since(start), (1, 5));
        assert_eq!(lines_of(&el), seen(n, &oracle(n, None)));

        let el = rich(vec![Span::new("hello "), Span::new("bold").weight(600), Span::new(" world")]).font_size(10);
        let leaf = node(&el);
        let n = state(&el);
        let start = counts();
        assert_eq!(n.natural_width(&leaf.box_), 80);
        assert_eq!(n.natural_height(&leaf.box_, 80), 10);
        assert_eq!(since(start), (1, 5));
        assert_eq!(lines_of(&el), seen(n, &oracle(n, Some(80))));
        let start = counts();
        assert_eq!(n.natural_height(&leaf.box_, 50), 20);
        assert_eq!(since(start), (1, 10));
        assert_eq!(lines_of(&el), seen(n, &oracle(n, Some(50))));
        assert_eq!(lines_of(&el).len(), 2);
    }

    struct OldRun {
        end: usize,
        style: RunStyle,
        link: Option<Link>,
    }

    fn old_flatten(spans: Vec<Span>) -> (String, Vec<OldRun>) {
        let mut text = String::with_capacity(spans.iter().map(|s| s.text.len()).sum());
        let mut runs = Vec::with_capacity(spans.len());
        for span in spans {
            if span.text.is_empty() {
                continue;
            }
            text.push_str(&span.text);
            runs.push(OldRun { end: text.len(), style: span.style, link: span.link });
        }
        text.shrink_to_fit();
        (text, runs)
    }

    fn old_change(old: &(String, Vec<OldRun>), new: &(String, Vec<OldRun>)) -> Option<bool> {
        let same_layout = old.0 == new.0
            && old.1.len() == new.1.len()
            && old.1.iter().zip(&new.1).all(|(a, b)| a.end == b.end && same_metrics(&a.style, &b.style));
        let same_paint = same_layout
            && old.1.iter().zip(&new.1).all(|(a, b)| a.style == b.style && a.link.is_some() == b.link.is_some());
        if same_paint { None } else { Some(!same_layout) }
    }

    fn old_fingerprint(n: &RichNode, old: &(String, Vec<OldRun>)) -> u64 {
        let mut out = std::collections::hash_map::DefaultHasher::new();
        crate::element::hash_with(
            |h| {
                old.0.hash(h);
                for run in &old.1 {
                    let s = &run.style;
                    (run.end, s.color, s.size, s.weight, s.face, s.italic, s.strike, s.nowrap).hash(h);
                    s.chip.map(|c| (c.background, c.border, c.radius, c.pad_x)).hash(h);
                    if s.underline {
                        1u8.hash(h);
                    }
                }
                (n.size.get(), n.weight.get(), n.face.get(), n.white_space.get() as u8).hash(h);
                n.sel.get().hash(h);
            },
            &mut out,
        );
        std::hash::Hasher::finish(&out)
    }

    fn fingerprint(n: &RichNode) -> u64 {
        let mut out = std::collections::hash_map::DefaultHasher::new();
        assert!(n.fingerprint(&mut out));
        std::hash::Hasher::finish(&out)
    }

    fn same_runs(n: &RichNode, old: &(String, Vec<OldRun>), what: &str) {
        assert_eq!(*n.text.borrow(), old.0, "text, {what}");
        let runs = n.runs.borrow();
        assert_eq!(runs.len(), old.1.len(), "runs, {what}");
        for (i, ((end, style, link), run)) in runs.iter().zip(&old.1).enumerate() {
            assert_eq!(end, run.end, "end of run {i}, {what}");
            assert!(*style == run.style, "style of run {i}, {what}");
            assert!(same_link(link, run.link.as_ref()), "link of run {i}, {what}");
        }
        for (i, (style, link)) in runs.styles.iter().enumerate() {
            let twice = runs.styles[i + 1..].iter().any(|(s, l)| s == style && same_link(l.as_ref(), link.as_ref()));
            assert!(!twice, "style {i} held twice, {what}");
        }
        assert!(runs.runs.iter().all(|r| r.style < runs.styles.len()), "{what}");
    }

    fn random_style(random: &mut impl FnMut(u32) -> u32, faces: &[Face]) -> RunStyle {
        let mut style = RunStyle::default();
        if random(2) == 0 {
            style.color = Some(random(4));
        }
        if random(2) == 0 {
            style.size = Some([12, 16, 24][random(3) as usize]);
        }
        if random(2) == 0 {
            style.weight = Some([400, 600][random(2) as usize]);
        }
        if random(2) == 0 {
            style.face = Some(faces[random(faces.len() as u32) as usize]);
        }
        style.italic = random(4) == 0;
        style.strike = random(4) == 0;
        style.nowrap = random(4) == 0;
        if random(4) == 0 {
            let border = if random(2) == 0 { Some(random(3)) } else { None };
            style.chip = Some(Chip { background: random(3), border, radius: random(4) as i32, pad_x: random(3) as i32 });
        }
        style
    }

    fn random_text(random: &mut impl FnMut(u32) -> u32) -> String {
        const BITS: [&str; 10] = ["\u{e9}", "\u{65e5}\u{672c}", "\u{1f642}", "a\u{301}", "\u{3000}", "\t", " ", "\n", "x", "_"];
        match random(3) {
            0 => run_text(random),
            1 => {
                let mut text = String::new();
                for _ in 0..random(6) {
                    text.push_str(BITS[random(BITS.len() as u32) as usize]);
                }
                text
            }
            _ => words(random),
        }
    }

    fn random_spans(random: &mut impl FnMut(u32) -> u32, palette: &[RunStyle], links: &[Link]) -> Vec<Span> {
        let mut spans = Vec::new();
        for _ in 0..random(60) {
            let text = random_text(random);
            let style = palette[random(palette.len() as u32) as usize];
            let link = match random(4) {
                0 => Some(links[random(links.len() as u32) as usize].clone()),
                1 => Some(Rc::new(|| {}) as Link),
                _ => None,
            };
            spans.push(Span { text, style, link });
        }
        spans
    }

    fn next_spans(
        random: &mut impl FnMut(u32) -> u32,
        spans: &[Span],
        palette: &[RunStyle],
        links: &[Link],
        faces: &[Face],
    ) -> Vec<Span> {
        let mut next = spans.to_vec();
        let at = if next.is_empty() { None } else { Some(random(next.len() as u32) as usize) };
        match (random(6), at) {
            (0, _) => {}
            (1, _) => {
                for span in next.iter_mut().filter(|s| s.link.is_some()) {
                    span.link = Some(Rc::new(|| {}) as Link);
                }
            }
            (2, Some(i)) => next[i].style.color = Some(next[i].style.color.map_or(0, |c| c + 1)),
            (3, Some(i)) => next[i].style = random_style(random, faces),
            (4, Some(i)) => next[i].text = random_text(random),
            _ => next = random_spans(random, palette, links),
        }
        next
    }

    #[test]
    fn runs_that_share_their_styles_stand_and_change_as_runs_that_held_their_own() {
        let mut random = lcg(0xBB67_AE85);
        // The same name in two places: equal faces, whichever of them a run is given.
        let serif: &'static str = Box::leak("Serif".to_string().into_boxed_str());
        let faces = [Face::Ui, Face::Mono, Face::Named("Serif"), Face::Named(serif)];
        let modes = [WhiteSpace::Normal, WhiteSpace::NoWrap];
        let mut answers = [0usize; 3];
        for case in 0..400 {
            let palette: Vec<RunStyle> = (0..1 + random(5)).map(|_| random_style(&mut random, &faces)).collect();
            let links: Vec<Link> = (0..1 + random(3)).map(|_| Rc::new(|| {}) as Link).collect();
            let before = random_spans(&mut random, &palette, &links);
            let after = next_spans(&mut random, &before, &palette, &links, &faces);
            let (old_before, old_after) = (old_flatten(before.clone()), old_flatten(after.clone()));
            let what = format!("case {case}");

            let el = rich(before).font_size(16);
            let leaf = node(&el);
            let (n, box_) = (state(&el), &leaf.box_);
            same_runs(n, &old_before, &what);
            assert_eq!(fingerprint(n), old_fingerprint(n, &old_before), "fingerprint before, {what}");

            let answer = n.set_spans(after);
            assert_eq!(answer, old_change(&old_before, &old_after), "change, {what}");
            answers[match answer { None => 0, Some(false) => 1, Some(true) => 2 }] += 1;
            same_runs(n, &old_after, &what);
            assert_eq!(fingerprint(n), old_fingerprint(n, &old_after), "fingerprint after, {what}");

            let pairs: Vec<(usize, RunStyle)> = old_after.1.iter().map(|r| (r.end, r.style)).collect();
            for width in [None, Some(1), Some(37), Some(90), Some(10_000)] {
                let expected = seen(n, &oracle_of(n, &old_after.0, &pairs, width));
                assert_eq!(seen(n, &n.layout(width)), expected, "layout at {width:?}, {what}");
            }
            let wrap = random(2) == 0;
            n.set_wrap(Some(modes[usize::from(!wrap)]), None);
            let unwrapped = oracle_of(n, &old_after.0, &pairs, None);
            let widest = unwrapped.iter().map(|l| l.w).max().unwrap_or(0);
            assert_eq!(n.natural_width(box_), widest + box_.pad_h() + box_.scrollbar_gutter.get(), "natural width, {what}");
            for width in [1, 37, 90, 10_000] {
                n.natural_height(box_, width);
                let inner = RichNode::inner_width(box_, width);
                let expected = seen(n, &oracle_of(n, &old_after.0, &pairs, wrap.then_some(inner)));
                assert_eq!(lines_of(&el), expected, "lines at {width}, wrap {wrap}, {what}");
            }
            agrees(n, &what);
        }
        assert!(answers.iter().all(|&count| count > 0), "every answer seen: {answers:?}");

        let styles: Vec<RunStyle> = (0..9).map(|i| RunStyle { color: Some(i), ..RunStyle::default() }).collect();
        let line: Vec<Span> = (0..53).map(|i| Span { text: "ab ".to_string(), style: styles[i % 9], link: None }).collect();
        let el = rich(line);
        let runs = state(&el).runs.borrow();
        assert_eq!((runs.runs.len(), runs.styles.len()), (53, 9));
        let shared = runs.runs.len() * std::mem::size_of::<Run>() + runs.styles.len() * std::mem::size_of::<(RunStyle, Option<Link>)>();
        assert!(std::mem::size_of::<Run>() < std::mem::size_of::<OldRun>());
        assert!(shared < 53 * std::mem::size_of::<OldRun>(), "{shared} bytes");
    }
}
