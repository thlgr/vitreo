use crate::element::{Element, Rect};
use crate::engine;

/// The colors an element is painted with now, where it shows in the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paint {
    /// As scrolled, cut to what holds it.
    pub rect: Rect,
    pub radius: i32,
    pub background: Option<u32>,
    pub border: Option<u32>,
    /// Only what draws by itself (text, a vector, a canvas) has one.
    pub foreground: Option<u32>,
}

/// What the window shows, back to front, leaving out what `skip` takes with all it holds. The
/// window is brought up to date first, so signals set just before count: two calls with a color
/// changed in between tell what is painted with it, and nothing reaches the screen between them.
/// Call it from a handler, not from what builds or binds an element.
pub fn paints(mut skip: impl FnMut(&Element) -> bool) -> Vec<Paint> {
    engine::update_frame();
    let Some(root) = crate::win::root() else { return Vec::new() };
    let (w, h) = crate::win::size();
    let mut out = Vec::new();
    walk(&root, Rect { x: 0, y: 0, w, h }, engine::DEFAULT_FG, &mut skip, &mut out);
    out
}

fn walk(el: &Element, clip: Rect, inherited: u32, skip: &mut dyn FnMut(&Element) -> bool, out: &mut Vec<Paint>) {
    match el {
        Element::Show(n) => {
            if n.value.get() {
                walk(&n.inner, clip, inherited, skip, out);
            }
            return;
        }
        Element::Reactive(n) => return walk(&n.inner.borrow(), clip, inherited, skip, out),
        _ => {}
    }
    let Some(s) = el.box_style() else { return };
    if el.hidden() || s.opacity.get() <= 0.0 || skip(el) {
        return;
    }
    let st = engine::resolved_style_with_focus(el, s, engine::is_hovered(el));
    let fg = st.fg.unwrap_or(inherited);
    let under = s.parent_bg.get();
    let ink = || crate::look::on(st.bg.map_or(under, |bg| engine::mix(bg, under, st.bg_alpha))).ink;
    let rect = el.rect().intersect(clip);
    if rect.w > 0 && rect.h > 0 {
        let sides = s.has_side_borders().then(|| [&s.b_top, &s.b_right, &s.b_bottom, &s.b_left].into_iter().find_map(|b| b.get()));
        let paint = Paint {
            rect,
            radius: st.radius,
            background: st.bg.filter(|_| st.bg_alpha > 0.0),
            border: st.ring.or(sides.flatten()).filter(|(width, _)| *width > 0).map(|(_, color)| color),
            foreground: matches!(el, Element::Leaf(_)).then(|| crate::look::or(fg, ink())),
        };
        if paint.background.or(paint.border).or(paint.foreground).is_some() {
            out.push(paint);
        }
    }
    if let Element::Container(c) = el {
        let clip = if c.clips() { rect } else { clip };
        if clip.w > 0 && clip.h > 0 {
            for child in engine::stacked(c, &c.children.borrow()) {
                walk(child, clip, fg, skip, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{column, label};

    #[test]
    fn what_is_painted_comes_back_to_front_cut_and_without_what_is_skipped() {
        let hidden = label("no").visible(|| false);
        let skipped = column([label("tool")]).background(3).find_scope(9);
        let inner = column([label("in").color(7)]).background(2).height(50).width(20);
        let root = column([inner, hidden, skipped]).background(1).overflow_hidden().width(40).height(30);
        crate::layout::layout_root(&root, 40, 30, 0);
        let mut out = Vec::new();
        let mut skip = |el: &Element| el.box_style().is_some_and(|s| s.has_cold() && s.find_scope.get() == Some(9));
        walk(&root, Rect { x: 0, y: 0, w: 40, h: 30 }, 0, &mut skip, &mut out);
        assert_eq!(out.iter().map(|p| (p.background, p.foreground)).collect::<Vec<_>>(), [(Some(1), None), (Some(2), None), (None, Some(7))]);
        assert_eq!(out[1].rect, Rect { x: 0, y: 0, w: 20, h: 30 });
    }
}
