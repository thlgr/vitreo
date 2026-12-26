use std::cell::{Cell, RefCell};
use std::hash::Hash;
use std::rc::Weak;

use crate::leaf::{leaf_cyclic, Leaf, LeafNode, UpdateCtx};
use crate::signal::{tracked, Listener};
use crate::style::BoxStyle;
use crate::{Face, Rect};

use super::input::InputNode;
use super::{Element, Ellipsis, TextAlign, TextWrap, WhiteSpace, BASE_FONT};

/// Layout-only cache key; font/style changes invalidate caches via [`TextNode::restyled`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct TextCacheKey {
    width: i32,
    pad_x: i32,
    pad_y: i32,
    gutter: i32,
}

/// Debug snapshot of font style to catch setters that forget [`TextNode::restyled`].
#[cfg(debug_assertions)]
type TextStyleSeen = (i32, i32, Face, bool, bool, WhiteSpace, u32, u32);

/// Cached line state: single unsplit line width, wrapped lines, or truncated ellipsis text.
pub(crate) enum Lines {
    Whole(i32),
    Split(Box<Wrapped>),
    Cut(Box<CutLine>),
}

pub(crate) struct CutLine {
    room: i32,
    place: Ellipsis,
    text: String,
    width: i32,
}

/// Wrapped lines at `width` (set to -1 on restyle to force full rewrap).
/// `was` holds the prior value before a text edit so `layout::rewrap_words` can reuse unchanged lines.
pub(crate) struct Wrapped {
    lines: Vec<(String, i32, std::ops::Range<usize>)>,
    width: i32,
    was: Option<String>,
    // How many of the lines the wrap before these left as they were (`layout::kept_lines`).
    kept: usize,
    /// The last line shown, as a clamp cuts it.
    cut: Option<Box<(String, i32)>>,
}

#[cfg(test)]
thread_local! {
    /// Text measures made on this thread to wrap text leaves and inputs.
    pub(crate) static WRAP_MEASURES: Cell<u64> = const { Cell::new(0) };
    /// Every line of a wrapped text drawn, the clip aside: what the lines left out are checked against.
    pub(crate) static ALL_LINES: Cell<bool> = const { Cell::new(false) };
}

pub struct TextNode {
    pub run: RefCell<Option<Box<dyn FnMut() -> String>>>,
    pub value: RefCell<String>,
    pub size: Cell<i32>,
    pub weight: Cell<i32>,
    pub paint_fg: Cell<u32>,
    pub face: Cell<Face>,
    pub italic: Cell<bool>,
    pub strike: Cell<bool>,
    pub align: Cell<TextAlign>,
    pub white_space: Cell<WhiteSpace>,
    pub ellipsis: Cell<bool>,
    pub(crate) ellipsis_at: Cell<Ellipsis>,
    /// How many lines of wrapped text show (CSS `line-clamp`); 0 is all of them.
    pub(crate) clamp: Cell<u16>,
    pub(crate) wrap_style: Cell<TextWrap>,
    /// CSS `letter-spacing` in px.
    pub letter_spacing: Cell<f32>,
    pub(crate) lines: RefCell<Lines>,
    pub(crate) line_height: Cell<f32>,
    /// CSS `line-height` in px (0 = the font's natural height); glyphs sit at the half-leading.
    pub css_line: Cell<f32>,
    pub(crate) lead: Cell<f32>,
    pub(crate) sel: Cell<Option<(usize, usize, u32)>>,
    pub(crate) wrap_cache: Cell<Option<(TextCacheKey, i32)>>,
    pub(crate) natural_width_cache: Cell<Option<(TextCacheKey, i32)>>,
    #[cfg(debug_assertions)]
    style_seen: Cell<Option<TextStyleSeen>>,
    pub version: Cell<u64>,
    pub rendered: Cell<u64>,
    pub listener: Option<Listener>,
}

impl TextNode {
    fn cache_key(&self, width: i32, box_: &BoxStyle) -> TextCacheKey {
        TextCacheKey { width, pad_x: box_.pad_h(), pad_y: box_.pad_v(), gutter: box_.scrollbar_gutter.get() }
    }

    /// Invalidates caches after any non-value font/wrap style change.
    pub(crate) fn restyled(&self) {
        self.wrap_cache.set(None);
        self.natural_width_cache.set(None);
        let mut lines = self.lines.borrow_mut();
        match &mut *lines {
            Lines::Split(split) => (split.width, split.was) = (-1, None),
            Lines::Cut(_) => *lines = Lines::Whole(0),
            Lines::Whole(_) => {}
        }
    }

    fn changed_from(&self, was: String) {
        self.wrap_cache.set(None);
        self.natural_width_cache.set(None);
        if let Lines::Split(split) = &mut *self.lines.borrow_mut() {
            if split.was.is_none() {
                split.was = Some(was);
            }
        }
    }

    #[cfg(debug_assertions)]
    fn style_now(&self) -> TextStyleSeen {
        (
            self.size.get(),
            self.weight.get(),
            self.face.get(),
            self.italic.get(),
            self.strike.get(),
            self.white_space.get(),
            self.css_line.get().to_bits(),
            self.letter_spacing.get().to_bits(),
        )
    }

    fn cache_filled(&self) {
        #[cfg(debug_assertions)]
        self.style_seen.set(Some(self.style_now()));
    }

    fn cache_hit(&self) {
        #[cfg(debug_assertions)]
        debug_assert!(self.style_seen.get() == Some(self.style_now()), "a text style changed without TextNode::restyled()");
    }

    fn shown_lines(&self, count: usize) -> usize {
        match self.clamp.get() {
            0 => count,
            clamp => count.min(usize::from(clamp)),
        }
    }

    fn each_line(&self, mut f: impl FnMut(usize, &str, i32)) {
        match &*self.lines.borrow() {
            Lines::Whole(width) => f(0, &self.value.borrow(), *width),
            Lines::Cut(_) => f(0, &self.value.borrow(), 0),
            Lines::Split(split) => {
                let shown = self.shown_lines(split.lines.len());
                for (i, (line, width, _)) in split.lines[..shown].iter().enumerate() {
                    match split.cut.as_deref().filter(|_| i + 1 == shown) {
                        Some((line, width)) => f(i, line, *width),
                        None => f(i, line, *width),
                    }
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn wrapped(&self) -> Vec<(String, i32)> {
        let mut lines = Vec::new();
        self.each_line(|_, line, width| lines.push((line.to_string(), width)));
        lines
    }

    pub(super) fn measure(&self, value: &str) -> (i32, i32) {
        crate::win::measure_text_spaced(
            value,
            self.size.get(),
            self.weight.get(),
            self.italic.get(),
            self.strike.get(),
            self.face.get(),
            self.letter_spacing.get(),
        )
    }

    // Keyed by width only because measure and place passes offer different heights for the same width.
    pub(super) fn natural_height(&self, box_: &BoxStyle, width: i32) -> i32 {
        let inner = (width - box_.pad_h()).max(0);
        let key = self.cache_key(inner, box_);
        if let Some((previous, height)) = self.wrap_cache.get() {
            if previous == key {
                self.cache_hit();
                return height;
            }
        }
        let measure = |value: &str| {
            #[cfg(test)]
            WRAP_MEASURES.with(|n| n.set(n.get() + 1));
            self.measure(value)
        };
        crate::stats::work::add(crate::stats::work::WRAPS, 1);
        // Fractional line heights (22.75px) stack exactly; only the box and glyph rows round.
        let css = self.css_line.get();
        let glyph_h = if css > 0.0 { measure("Ag").1 } else { 0 };
        self.lead.set(if css > 0.0 { (css - glyph_h as f32).max(0.0) / 2.0 } else { 0.0 });
        let natural = if self.white_space.get() == WhiteSpace::Normal {
            let value = self.value.borrow();
            // A value with nothing to break at is its own single line: no copy to keep.
            let unbroken = !value.bytes().any(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0c | b'-'));
            let style = self.wrap_style.get();
            let lines = if unbroken {
                Lines::Whole(if value.is_empty() { 0 } else { measure(&value).0 })
            } else {
                let before = match &mut *self.lines.borrow_mut() {
                    Lines::Split(split) if split.width == inner && style == TextWrap::Wrap => {
                        split.was.take().map(|was| (was, std::mem::take(&mut split.lines)))
                    }
                    _ => None,
                };
                let (lines, kept) = match before {
                    Some((was, old)) => {
                        let kept = crate::layout::kept_lines(&was, &old, &value);
                        (crate::layout::rewrap_words(&was, old, &value, inner, |s| measure(s).0), kept)
                    }
                    None => {
                        let lines = crate::layout::wrap_words_ranged(&value, inner, |s| measure(s).0);
                        (crate::layout::shape_lines(&value, lines, style, inner, |s| measure(s).0), 0)
                    }
                };
                match lines.as_slice() {
                    [(line, width, _)] if *line == *value => Lines::Whole(*width),
                    _ => {
                        let shown = self.shown_lines(lines.len());
                        let cut = (shown < lines.len())
                            .then(|| Box::new(crate::layout::clamped_line(&lines[shown - 1].0, inner, |s| measure(s).0)));
                        Lines::Split(Box::new(Wrapped { lines, width: inner, was: None, kept, cut }))
                    }
                }
            };
            let count = match &lines {
                Lines::Whole(_) | Lines::Cut(_) => 1,
                Lines::Split(split) => self.shown_lines(split.lines.len()),
            };
            let height = if css > 0.0 { css } else { measure("Ag").1 as f32 };
            self.line_height.set(height);
            let total = (height * count as f32).round() as i32 + box_.pad_v();
            *self.lines.borrow_mut() = lines;
            total
        } else if css > 0.0 {
            css.round() as i32 + box_.pad_v()
        } else {
            measure(&self.value.borrow()).1 + box_.pad_v()
        };
        self.wrap_cache.set(Some((key, natural)));
        self.cache_filled();
        natural
    }

    /// Damage rect from the first changed line down (padded half a line up for overhanging glyphs).
    fn changed_part(&self, box_: &BoxStyle) -> Rect {
        let r = box_.rect.get();
        let kept = match &*self.lines.borrow() {
            // The last line a clamp shows ends in what comes after it.
            Lines::Split(split) => split.kept.min(self.shown_lines(split.lines.len()).saturating_sub(usize::from(self.clamp.get() > 0))),
            Lines::Whole(_) | Lines::Cut(_) => 0,
        };
        if kept == 0 || self.sel.get().is_some() {
            return r;
        }
        let content = box_.content_rect();
        let top = (content.y as f32 + self.lead.get() + (kept as f32 - 0.5) * self.line_height.get()).floor() as i32;
        let top = top.clamp(r.y, r.y + r.h);
        Rect { y: top, h: r.y + r.h - top, ..r }
    }

    /// True if rewrapped text still fits `r` without relayout; `held` is `None` for fixed width, else prior `wider`.
    fn keeps_box(&self, box_: &BoxStyle, el: &Element, r: Rect, held: Option<bool>, height_before: i32) -> bool {
        let height_after = self.natural_height(box_, r.w);
        // Auto width stays capped to parent room only while the text still exceeds it.
        let width_kept = held.is_none_or(|held| held && r.w > box_.min_w.get().unwrap_or(0) && self.wider(box_, r.w, false));
        if !width_kept || !crate::layout::width_unasked(el) {
            return false;
        }
        let clamp = |h: i32| h.min(box_.max_h.get().unwrap_or(i32::MAX)).max(box_.min_h.get().unwrap_or(0)).max(0);
        box_.h.get().is_some() || (clamp(height_before) == r.h && clamp(height_after) == r.h)
    }

    /// True if natural width exceeds (or equals, when `!strict`) `outer`, inferring from wrap cache when possible.
    pub(super) fn wider(&self, box_: &BoxStyle, outer: i32, strict: bool) -> bool {
        let past = |natural: i32| if strict { natural > outer } else { natural >= outer };
        if let Some((key, width)) = self.natural_width_cache.get() {
            if key == self.cache_key(0, box_) {
                return past(width);
            }
        }
        let inner = (outer - box_.pad_h()).max(0);
        if self.wrap_cache.get().is_some_and(|(key, _)| key == self.cache_key(inner, box_)) {
            let hard = |c: char| matches!(c, '\t' | '\n' | '\r' | '\x0b' | '\x0c' | '\u{85}' | '\u{2028}' | '\u{2029}');
            match &*self.lines.borrow() {
                Lines::Whole(width) => return past(width + box_.pad_h() + box_.scrollbar_gutter.get()),
                Lines::Split(split) if split.lines.len() > 1 && !self.value.borrow().contains(hard) => return true,
                _ => {}
            }
        }
        past(self.natural_width(box_))
    }

    pub(crate) fn display_text(&self, inner_w: i32) -> (String, i32) {
        self.with_display(inner_w, |text, width| (text.to_string(), width))
    }

    /// Borrows the single painted line (avoiding allocation on paint) and its width when aligned.
    fn with_display<R>(&self, inner_w: i32, f: impl FnOnce(&str, i32) -> R) -> R {
        let value = self.value.borrow();
        if self.ellipsis.get() && self.white_space.get() == WhiteSpace::NoWrap {
            let place = self.ellipsis_at.get();
            if let Lines::Cut(cut) = &*self.lines.borrow() {
                if cut.room == inner_w && cut.place == place {
                    self.cache_hit();
                    return f(&cut.text, cut.width);
                }
            }
            let (text, width) = crate::layout::truncate_at(&value, inner_w, place, |s| self.measure(s).0);
            let result = f(&text, width);
            if let std::borrow::Cow::Owned(text) = text {
                *self.lines.borrow_mut() = Lines::Cut(Box::new(CutLine { room: inner_w, place, text, width }));
                self.cache_filled();
            }
            result
        } else {
            let width = if self.align.get() == TextAlign::Left { 0 } else { self.measure(&value).0 };
            f(&value, width)
        }
    }

    fn width_of(&self, s: &str) -> i32 {
        self.measure(s)
        .0
    }

    fn line_x(&self, r: Rect, width: i32) -> i32 {
        match self.align.get() {
            TextAlign::Left => r.x,
            TextAlign::Center => r.x + (r.w - width) / 2,
            TextAlign::Right => r.x + r.w - width,
        }
    }

    /// The painted lines; selection offsets count their chars plus one separator between lines.
    pub(crate) fn sel_lines(&self, box_: &BoxStyle) -> Vec<SelLine> {
        let r = box_.content_rect();
        if self.white_space.get() == WhiteSpace::Normal {
            let pitch = self.line_height.get().max(1.0);
            let h = pitch.round() as i32;
            let mut lines = Vec::new();
            self.each_line(|i, line, width| {
                lines.push(SelLine {
                    text: line.to_string(),
                    x: self.line_x(r, width),
                    y: r.y + (i as f32 * pitch).floor() as i32,
                    h,
                })
            });
            return lines;
        }
        let (text, _) = self.display_text(r.w);
        let width = self.width_of(&text);
        vec![SelLine { x: self.line_x(r, width), y: r.y, h: r.h.max(1), text }]
    }

    pub(crate) fn sel_len(&self, box_: &BoxStyle) -> usize {
        let lines = self.sel_lines(box_);
        lines.iter().map(|l| l.text.chars().count()).sum::<usize>() + lines.len().saturating_sub(1)
    }

    fn prefix_width(&self, text: &str, chars: usize) -> i32 {
        let end = text.char_indices().nth(chars).map_or(text.len(), |(i, _)| i);
        if end == 0 { 0 } else { self.width_of(&text[..end]) }
    }

    fn char_at(&self, text: &str, dx: i32) -> usize {
        let n = text.chars().count();
        if dx <= 0 || n == 0 {
            return 0;
        }
        let (mut lo, mut hi) = (0usize, n);
        while lo < hi {
            let mid = (lo + hi + 1) / 2;
            if self.prefix_width(text, mid) <= dx { lo = mid } else { hi = mid - 1 }
        }
        if lo < n && self.prefix_width(text, lo + 1) - dx < dx - self.prefix_width(text, lo) {
            lo + 1
        } else {
            lo
        }
    }

    pub(crate) fn offset_at(&self, box_: &BoxStyle, x: i32, y: i32) -> usize {
        let lines = self.sel_lines(box_);
        let mut start = 0;
        for (i, line) in lines.iter().enumerate() {
            if y < line.y + line.h || i + 1 == lines.len() {
                return start + self.char_at(&line.text, x - line.x);
            }
            start += line.text.chars().count() + 1;
        }
        0
    }

    /// Whether wrapped line `i` broke after a hyphen: nothing stands between it and the next.
    fn broke_in_word(&self, i: usize) -> bool {
        match &*self.lines.borrow() {
            Lines::Split(split) => matches!(split.lines.get(i..i + 2), Some([(_, _, a), (_, _, b)]) if a.end == b.start),
            Lines::Whole(_) | Lines::Cut(_) => false,
        }
    }

    pub(crate) fn sel_text(&self, box_: &BoxStyle, a: usize, b: usize) -> String {
        let lines = self.sel_lines(box_);
        if (0..lines.len()).any(|i| self.broke_in_word(i)) {
            let mut chars = Vec::new();
            for (i, line) in lines.iter().enumerate() {
                chars.extend(line.text.chars().map(Some));
                chars.push((!self.broke_in_word(i)).then_some(' '));
            }
            chars.pop();
            return chars.into_iter().skip(a).take(b.saturating_sub(a)).flatten().collect();
        }
        let flat = lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" ");
        let len = flat.chars().count();
        if a == 0 && b >= len && lines.len() == 1 && flat != *self.value.borrow() {
            return self.value.borrow().clone();
        }
        flat.chars().skip(a).take(b.saturating_sub(a)).collect()
    }

    pub(crate) fn word_at(&self, box_: &BoxStyle, offset: usize) -> (usize, usize) {
        let lines = self.sel_lines(box_);
        let chars: Vec<char> = lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" ").chars().collect();
        crate::select::word_range(&chars, offset)
    }

    pub(crate) fn range_rects(&self, box_: &BoxStyle, a: usize, b: usize) -> Vec<Rect> {
        let (mut out, mut start) = (Vec::new(), 0);
        for line in self.sel_lines(box_).iter() {
            let end = start + line.text.chars().count();
            let (lo, hi) = (a.max(start), b.min(end));
            if lo < hi {
                let x0 = line.x + self.prefix_width(&line.text, lo - start);
                let x1 = line.x + self.prefix_width(&line.text, hi - start);
                out.push(Rect { x: x0, y: line.y, w: x1 - x0, h: line.h });
            }
            start = end + 1;
        }
        out
    }

    fn paint_selection(&self, box_: &BoxStyle) {
        let Some((a, b, color)) = self.sel.get().filter(|(a, b, _)| a < b) else { return };
        let lines = self.sel_lines(box_);
        let mut start = 0;
        for (i, line) in lines.iter().enumerate() {
            let len = line.text.chars().count();
            let end = start + len;
            let last = i + 1 == lines.len();
            let lo = a.max(start);
            let hi = b.min(end);
            let trailing = !last && b > end && a <= end;
            if lo < hi || trailing {
                let x0 = line.x + self.prefix_width(&line.text, lo.min(end) - start);
                let mut x1 = line.x + self.prefix_width(&line.text, hi.max(lo) - start);
                if trailing {
                    x1 += self.width_of(" ").max(3);
                }
                crate::raster::fill_alpha(Rect { x: x0, y: line.y, w: x1 - x0, h: line.h }, color, 0.4);
            }
            start = end + 1;
        }
    }
}

impl Leaf for TextNode {
    fn forget_measures(&self) {
        self.restyled();
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn caps_to_parent(&self) -> bool {
        self.ellipsis.get() || self.white_space.get() == WhiteSpace::Normal
    }

    fn aligned(&self) -> bool {
        self.align.get() != TextAlign::Left
    }

    fn cut_to_fit(&self) -> bool {
        self.white_space.get() == WhiteSpace::NoWrap
    }

    fn natural_width(&self, box_: &BoxStyle) -> i32 {
        let key = self.cache_key(0, box_);
        if let Some((previous, width)) = self.natural_width_cache.get() {
            if previous == key {
                self.cache_hit();
                return width;
            }
        }
        let inner = self.measure(&self.value.borrow())
        .0;
        let width = inner + box_.pad_h() + box_.scrollbar_gutter.get();
        self.natural_width_cache.set(Some((key, width)));
        self.cache_filled();
        width
    }

    fn layout_height(&self, box_: &BoxStyle, width: i32, offered_h: Option<i32>) -> i32 {
        let natural = self.natural_height(box_, width);
        box_.h.get().or(offered_h).unwrap_or(natural).max(0)
    }


    fn fingerprint(&self, hash: &mut dyn std::hash::Hasher) -> bool {
        hash_with(
            |h| {
                self.value.borrow().hash(h);
                (self.white_space.get() as u8).hash(h);
                (self.ellipsis.get(), self.ellipsis_at.get(), self.clamp.get()).hash(h);
                (
                    self.size.get(),
                    self.weight.get(),
                    self.face.get(),
                    self.italic.get(),
                    self.strike.get(),
                    self.align.get() as u8,
                    self.css_line.get().to_bits(),
                    self.letter_spacing.get().to_bits(),
                )
                    .hash(h);
                self.sel.get().hash(h);
            },
            hash,
        );
        true
    }

    fn paint(&self, box_: &BoxStyle, fg: u32) {
        let r = box_.content_rect();
        if crate::find::ink().is_none() {
            self.paint_fg.set(fg);
            self.paint_selection(box_);
        }
        let draw_line = |value: &str, width: i32, y: i32| {
            crate::win::draw_text_in(
                value,
                self.line_x(r, width),
                y,
                self.size.get(),
                self.weight.get(),
                self.italic.get(),
                self.strike.get(),
                self.face.get(),
                self.letter_spacing.get(),
                fg,
                Some(box_.rect.get()),
            );
        };
        if self.white_space.get() == WhiteSpace::Normal {
            // Skip lines outside the clip rect (allowing up to `reach` px for overhanging glyphs).
            let shown = crate::win::current_clip(box_.rect.get());
            let line_h = self.line_height.get().ceil() as i32;
            let reach = self.size.get().max(line_h);
            self.each_line(|i, line, width| {
                let y = r.y + (self.lead.get() + i as f32 * self.line_height.get()).floor() as i32;
                #[cfg(test)]
                let all = ALL_LINES.get();
                #[cfg(not(test))]
                let all = false;
                if !all && (y + line_h + reach <= shown.y || y - reach >= shown.y + shown.h) {
                    return;
                }
                draw_line(line, width, y);
            });
        } else {
            self.with_display(r.w, |display, width| draw_line(display, width, r.y + self.lead.get().floor() as i32));
        }
        self.rendered.set(self.version.get());
    }

    fn update(&self, box_: &BoxStyle, el: &Element, ctx: &mut UpdateCtx<'_>) -> bool {
        if self.version.get() == self.rendered.get() {
            return false;
        }
        self.rendered.set(self.version.get());
        let Some(listener) = &self.listener else {
            return false;
        };
        crate::stats::work::add(crate::stats::work::TEXTS, 1);
        let s = tracked(listener, || self.run.borrow_mut().as_mut().unwrap()());
        if s == *self.value.borrow() {
            return false;
        }
        let r = box_.rect.get();
        if self.white_space.get() == WhiteSpace::Normal {
            let height_before = self.natural_height(box_, r.w);
            let held = box_.w.get().is_none().then(|| self.wider(box_, r.w, true));
            let was = std::mem::replace(&mut *self.value.borrow_mut(), s);
            self.changed_from(was);
            if self.keeps_box(box_, el, r, held, height_before) {
                ctx.damage(self.changed_part(box_).inflate(1));
                return false;
            }
            ctx.damage(r.inflate(1));
            ctx.relayout();
            return true;
        }
        ctx.damage(r.inflate(1));
        let previous = self.measure(&self.value.borrow());
        let next = self.measure(&s);
        *self.value.borrow_mut() = s;
        self.restyled();
        if (box_.w.get().is_none() && previous.0 != next.0) || (box_.h.get().is_none() && previous.1 != next.1) {
            ctx.relayout();
            return true;
        }
        false
    }

    fn set_font_size(&self, size: i32) -> bool {
        self.size.set(size);
        self.restyled();
        true
    }
    fn set_font_weight(&self, weight: i32) -> bool {
        self.weight.set(weight);
        self.restyled();
        true
    }
    fn set_font_face(&self, face: Face) -> bool {
        self.face.set(face);
        self.restyled();
        true
    }
}


/// One painted line of a text leaf, in client coordinates.
pub(crate) struct SelLine {
    pub text: String,
    pub x: i32,
    pub y: i32,
    pub h: i32,
}

pub(crate) fn hash_with(f: impl FnOnce(&mut crate::idhash::ContentHasher), out: &mut dyn std::hash::Hasher) {
    let mut h = crate::idhash::ContentHasher::default();
    f(&mut h);
    out.write_u64(std::hash::Hasher::finish(&h));
}

pub(super) fn set_line_height(el: &Element, value: f32, at: &std::panic::Location<'_>) {
    let value = if value.is_finite() { value.max(0.0) } else { 0.0 };
    el.with_leaf::<TextNode, _>(|_, n| {
        n.css_line.set(value);
        n.restyled();
    })
        .or_else(|| el.with_leaf::<crate::rich::RichNode, _>(|_, n| n.set_wrap(None, Some(value.round() as i32))))
        .or_else(|| el.with_leaf::<InputNode, _>(|_, n| n.line_height.set(value)))
        .unwrap_or_else(|| panic!("line_height() requires text (called at {at})"));
}

pub fn label(value: impl Into<String>) -> Element {
    text_node(value.into(), None)
}

pub fn text(f: impl FnMut() -> String + 'static) -> Element {
    text_node(String::new(), Some(Box::new(f)))
}

fn text_node(value: String, run: Option<Box<dyn FnMut() -> String>>) -> Element {
    let (el, node) = leaf_cyclic(|weak: &Weak<LeafNode<TextNode>>| {
        let listener = run.as_ref().map(|_| {
            let weak = weak.clone();
            crate::engine::listener(move || {
                if let Some(n) = weak.upgrade() {
                    crate::engine::invalidate_link(&n.box_.link);
                    n.state.version.set(n.state.version.get() + 1);
                }
            })
        });
        (
            BoxStyle::default(),
            TextNode {
                run: RefCell::new(run),
                value: RefCell::new(value),
                size: Cell::new(BASE_FONT),
                weight: Cell::new(400),
                paint_fg: Cell::new(0),
                face: Cell::new(Face::Ui),
                italic: Cell::new(false),
                strike: Cell::new(false),
                align: Cell::new(TextAlign::Left),
                white_space: Cell::new(WhiteSpace::NoWrap),
                ellipsis: Cell::new(false),
                ellipsis_at: Cell::new(Ellipsis::End),
                clamp: Cell::new(0),
                wrap_style: Cell::new(TextWrap::Wrap),
                letter_spacing: Cell::new(0.0),
                lines: RefCell::new(Lines::Whole(0)),
                line_height: Cell::new(0.0),
                css_line: Cell::new(0.0),
                lead: Cell::new(0.0),
                sel: Cell::new(None),
                wrap_cache: Cell::new(None),
                natural_width_cache: Cell::new(None),
                #[cfg(debug_assertions)]
                style_seen: Cell::new(None),
                version: Cell::new(0),
                rendered: Cell::new(0),
                listener,
            },
        )
    });
    if let Some(listener) = &node.state.listener {
        let value = tracked(listener, || node.state.run.borrow_mut().as_mut().unwrap()());
        *node.state.value.borrow_mut() = value;
    }
    el
}
