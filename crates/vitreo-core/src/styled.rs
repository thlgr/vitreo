//! How an input shows ranges of its text (`Element::styled`): in another look, with something
//! drawn in their place, or as lines that stand apart from the rest. The text itself is never
//! changed, so what the caret, an edit or a copy works on is always the source.

use std::rc::Rc;

use crate::element::Inline;
use crate::{Face, Rect};

/// What a range of characters looks like; what is unset is the input's own.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RunLook {
    pub weight: Option<i32>,
    pub italic: bool,
    pub strike: bool,
    pub face: Option<Face>,
    pub size: Option<i32>,
    pub fg: Option<u32>,
    /// The color and the corner radius of the box behind it.
    pub bg: Option<(u32, i32)>,
    /// Room left inside the box at each end of the range.
    pub pad: i32,
}

#[derive(Clone)]
pub enum RunShow {
    Look(RunLook),
    /// Something else in place of the characters. The caret never stands among them, and only
    /// where `before` and `after` let it at their ends; Backspace after them removes them all.
    Stand { inline: Inline, before: bool, after: bool },
}

/// The characters `start..end` and how they are shown. Runs go in order and never overlap.
#[derive(Clone)]
pub struct InputRun {
    pub start: usize,
    pub end: usize,
    pub show: RunShow,
}

impl InputRun {
    pub fn look(start: usize, end: usize, look: RunLook) -> Self {
        Self { start, end, show: RunShow::Look(look) }
    }

    /// Characters nobody sees.
    pub fn hidden(start: usize, end: usize, before: bool, after: bool) -> Self {
        Self::stand(start, end, Inline { width: 0, draw: Rc::new(|_| {}) }, before, after)
    }

    pub fn stand(start: usize, end: usize, inline: Inline, before: bool, after: bool) -> Self {
        Self { start, end, show: RunShow::Stand { inline, before, after } }
    }

    fn stands(&self) -> Option<(bool, bool)> {
        match &self.show {
            RunShow::Stand { before, after, .. } => Some((*before, *after)),
            RunShow::Look(_) => None,
        }
    }

    fn lets(&self, at: usize) -> bool {
        self.stands().is_none_or(|(before, after)| {
            at < self.start || at > self.end || (at == self.start && before) || (at == self.end && after)
        })
    }
}

/// Whole lines of the text, `start..end` without the last newline, that stand apart.
#[derive(Clone, Default)]
pub struct InputBlock {
    pub start: usize,
    pub end: usize,
    /// Room left of the text, and right of it.
    pub indent: i32,
    pub right: i32,
    /// Room over the first line and under the last.
    pub above: i32,
    pub below: i32,
    /// How high its lines are; 0 is as the input's.
    pub line_height: i32,
    /// Draws what is behind the text, given all the block takes: the input's width, and the
    /// lines with the room over and under them.
    pub draw: Option<Rc<dyn Fn(Rect)>>,
}

#[derive(Clone, Default)]
pub struct InputStyle {
    pub runs: Vec<InputRun>,
    pub blocks: Vec<InputBlock>,
}

/// Where a line of the input is drawn, from the input's content corner.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct LineBox {
    pub x: i32,
    pub y: i32,
    pub h: i32,
}

impl InputStyle {
    pub(crate) fn is_empty(&self) -> bool {
        self.runs.is_empty() && self.blocks.is_empty()
    }

    fn run_at(&self, at: usize) -> Option<&InputRun> {
        let i = self.runs.partition_point(|r| r.end <= at);
        self.runs.get(i).filter(|r| r.start <= at)
    }

    fn block_at(&self, start: usize) -> Option<usize> {
        let i = self.blocks.partition_point(|b| b.end < start);
        self.blocks.get(i).filter(|b| b.start <= start).map(|_| i)
    }

    pub(crate) fn pieces(&self, start: usize, end: usize) -> impl Iterator<Item = (usize, usize, Option<&InputRun>)> {
        let mut at = start;
        let mut next = self.runs.partition_point(|r| r.end <= start);
        std::iter::from_fn(move || {
            if at >= end {
                return None;
            }
            let from = at;
            match self.runs.get(next) {
                Some(run) if run.start <= from => {
                    next += 1;
                    at = run.end.min(end);
                    Some((from, at, Some(run)))
                }
                run => {
                    at = run.map_or(end, |r| r.start.min(end));
                    Some((from, at, None))
                }
            }
        })
    }

    /// Snaps `at` out of disallowed `Stand` positions, preferring backward when `way < 0`.
    pub(crate) fn caret_near(&self, at: usize, way: i32, len: usize) -> usize {
        let free = |at: usize| {
            let i = self.runs.partition_point(|r| r.end < at);
            self.runs[i..].iter().take_while(|r| r.start <= at).all(|r| r.lets(at))
        };
        if free(at) {
            return at;
        }
        let ahead = || (at + 1..=len).find(|n| free(*n));
        let back = || (0..at).rev().find(|n| free(*n));
        let near = if way < 0 { back().or_else(ahead) } else { ahead().or_else(back) };
        near.unwrap_or(at)
    }

    /// The characters something stands for that end at `caret` (`back`), or start there.
    pub(crate) fn whole(&self, caret: usize, back: bool) -> Option<(usize, usize)> {
        let run = self.runs.iter().find(|r| r.stands().is_some() && if back { r.end == caret } else { r.start == caret })?;
        (run.start < run.end).then_some((run.start, run.end))
    }

    pub(crate) fn boxes(&self, lines: &[(usize, usize)], line_h: i32) -> Vec<LineBox> {
        let of: Vec<Option<usize>> = lines.iter().map(|line| self.block_at(line.0)).collect();
        let mut y = 0;
        let mut out = Vec::with_capacity(lines.len());
        for (i, at) in of.iter().enumerate() {
            let Some(block) = at.map(|b| &self.blocks[b]) else {
                out.push(LineBox { x: 0, y, h: line_h });
                y += line_h;
                continue;
            };
            let h = if block.line_height > 0 { block.line_height } else { line_h };
            if i == 0 || of[i - 1] != *at {
                y += block.above;
            }
            out.push(LineBox { x: block.indent, y, h });
            y += h;
            if of.get(i + 1) != Some(at) {
                y += block.below;
            }
        }
        out
    }

    pub(crate) fn height(&self, lines: &[(usize, usize)], boxes: &[LineBox]) -> i32 {
        let Some((last, line)) = boxes.last().zip(lines.last()) else { return 0 };
        last.y + last.h + self.block_at(line.0).map_or(0, |b| self.blocks[b].below)
    }

    pub(crate) fn wrap(&self, chars: &[char], width: i32, mut measure: impl FnMut(usize, usize) -> i32) -> Vec<(usize, usize)> {
        let mut lines = Vec::new();
        let (mut start, mut i, mut last_space) = (0, 0, None);
        let room = |start: usize| {
            self.block_at(start).map_or(width, |b| (width - self.blocks[b].indent - self.blocks[b].right).max(1))
        };
        while i < chars.len() {
            let stand = self.run_at(i).filter(|r| r.stands().is_some());
            let next = stand.map_or(i + 1, |r| r.end);
            if stand.is_none() && chars[i] == '\n' {
                lines.push((start, i));
                (start, i, last_space) = (i + 1, i + 1, None);
                continue;
            }
            if i > start && measure(start, next) > room(start) {
                let at = last_space.filter(|s| *s > start).unwrap_or(i);
                lines.push((start, at));
                start = if chars[at] == ' ' { at + 1 } else { at };
                (i, last_space) = (start, None);
                continue;
            }
            if stand.is_none() && chars[i] == ' ' {
                last_space = Some(i);
            }
            i = next;
        }
        lines.push((start, chars.len()));
        lines
    }
}

pub(crate) fn word_back(chars: &[char], at: usize) -> usize {
    let mut i = at;
    while i > 0 && chars[i - 1].is_whitespace() {
        i -= 1;
    }
    let Some(kind) = i.checked_sub(1).map(|p| in_word(chars[p])) else { return 0 };
    while i > 0 && !chars[i - 1].is_whitespace() && in_word(chars[i - 1]) == kind {
        i -= 1;
    }
    i
}

pub(crate) fn word_ahead(chars: &[char], at: usize) -> usize {
    let mut i = at;
    if let Some(kind) = chars.get(i).filter(|c| !c.is_whitespace()).map(|c| in_word(*c)) {
        while i < chars.len() && !chars[i].is_whitespace() && in_word(chars[i]) == kind {
            i += 1;
        }
    }
    while i < chars.len() && chars[i].is_whitespace() {
        i += 1;
    }
    i
}

pub(crate) fn word_around(chars: &[char], at: usize) -> (usize, usize) {
    if chars.is_empty() {
        return (0, 0);
    }
    let on = at.min(chars.len() - 1);
    let kind = |c: char| (c.is_whitespace(), in_word(c), c == '\n');
    let here = kind(chars[on]);
    let start = chars[..on].iter().rposition(|c| kind(*c) != here).map_or(0, |i| i + 1);
    let end = chars[on..].iter().position(|c| kind(*c) != here).map_or(chars.len(), |i| on + i);
    (start, end)
}

fn in_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hidden(start: usize, end: usize) -> InputRun {
        InputRun::hidden(start, end, false, true)
    }

    #[test]
    fn the_caret_goes_around_what_stands_for_characters() {
        // "ab\n- c": the marker at 3..5.
        let style = InputStyle { runs: vec![hidden(3, 5)], blocks: vec![] };
        assert_eq!(style.caret_near(2, 1, 6), 2);
        assert_eq!(style.caret_near(3, 1, 6), 5);
        assert_eq!(style.caret_near(4, -1, 6), 2);
        assert_eq!(style.caret_near(4, 0, 6), 5);
        assert_eq!(style.whole(5, true), Some((3, 5)));
        assert_eq!(style.whole(6, true), None);
    }

    #[test]
    fn pieces_cover_a_range_once() {
        let style = InputStyle { runs: vec![hidden(2, 4), hidden(4, 5)], blocks: vec![] };
        let cut: Vec<_> = style.pieces(1, 7).map(|(a, b, run)| (a, b, run.is_some())).collect();
        assert_eq!(cut, [(1, 2, false), (2, 4, true), (4, 5, true), (5, 7, false)]);
    }

    #[test]
    fn a_block_wraps_in_its_own_room_and_a_newline_inside_a_run_breaks_nothing() {
        let chars: Vec<char> = "aaaa bbbb\n~\ncc".chars().collect();
        let block = InputBlock { start: 0, end: 9, indent: 20, above: 3, below: 4, ..Default::default() };
        let style = InputStyle { runs: vec![hidden(10, 12)], blocks: vec![block] };
        let lines = style.wrap(&chars, 70, |a, b| 10 * (b - a) as i32);
        assert_eq!(lines, [(0, 4), (5, 9), (10, 14)]);
        let boxes = style.boxes(&lines, 10);
        assert_eq!(boxes, [LineBox { x: 20, y: 3, h: 10 }, LineBox { x: 20, y: 13, h: 10 }, LineBox { x: 0, y: 27, h: 10 }]);
        assert_eq!(style.height(&lines, &boxes), 37);
    }

    #[test]
    fn words_end_where_their_kind_does() {
        let chars: Vec<char> = "let a_b = (x1)".chars().collect();
        assert_eq!(word_back(&chars, 9), 8);
        assert_eq!(word_back(&chars, 8), 4);
        assert_eq!(word_ahead(&chars, 0), 4);
        assert_eq!(word_ahead(&chars, 10), 11);
        assert_eq!(word_around(&chars, 5), (4, 7));
        assert_eq!(word_around(&chars, 14), (13, 14));
    }
}
