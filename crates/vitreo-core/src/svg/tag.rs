//! A whole `<svg>` tag, read into shapes and layers and drawn.
//!
//! What it leaves out: text, embedded pictures, patterns, filters and `clipPathUnits`,
//! `maskContentUnits` other than the default. An animation that keeps its end
//! (`fill="freeze"`) is drawn at that end, any other at its start.

use std::collections::HashMap;
use std::rc::Rc;

use super::{downsample, fill, flatten, stroke_capsule, FillRule, Lexer, Subpath, SS};

type Point = (f32, f32);

/// The six numbers of `matrix(...)`.
#[derive(Clone, Copy, Debug)]
pub(super) struct Matrix([f32; 6]);

impl Matrix {
    const SAME: Matrix = Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    fn moved(x: f32, y: f32) -> Self {
        Matrix([1.0, 0.0, 0.0, 1.0, x, y])
    }

    fn turned(degrees: f32) -> Self {
        let (sin, cos) = degrees.to_radians().sin_cos();
        Matrix([cos, sin, -sin, cos, 0.0, 0.0])
    }

    /// `inner` first, then this.
    fn of(self, inner: Matrix) -> Self {
        let ([a, b, c, d, e, f], [g, h, i, j, k, l]) = (self.0, inner.0);
        Matrix([a * g + c * h, b * g + d * h, a * i + c * j, b * i + d * j, a * k + c * l + e, b * k + d * l + f])
    }

    fn apply(self, (x, y): Point) -> Point {
        let [a, b, c, d, e, f] = self.0;
        (a * x + c * y + e, b * x + d * y + f)
    }

    fn area(self) -> f32 {
        let [a, b, c, d, ..] = self.0;
        a * d - b * c
    }

    fn scale(self) -> f32 {
        self.area().abs().sqrt()
    }

    fn inverse(self) -> Option<Self> {
        let ([a, b, c, d, e, f], area) = (self.0, self.area());
        (area.abs() > 1e-12).then(|| {
            Matrix([d / area, -b / area, -c / area, a / area, (c * f - d * e) / area, (b * e - a * f) / area])
        })
    }

    /// `view` into the middle of a box, as large as it goes (`xMidYMid meet`).
    pub(super) fn fit([vx, vy, vw, vh]: [f32; 4], [x, y, w, h]: [f32; 4]) -> Self {
        let scale = (w / vw).min(h / vh);
        Matrix([scale, 0.0, 0.0, scale, x + (w - vw * scale) / 2.0 - vx * scale, y + (h - vh * scale) / 2.0 - vy * scale])
    }

    fn read(text: &str) -> Self {
        text.split(')').filter_map(|part| part.split_once('(')).fold(Self::SAME, |at, (name, numbers)| {
            let n = numbers_of(numbers);
            let or = |i: usize, other: f32| n.get(i).copied().unwrap_or(other);
            let step = match name.trim_matches(|c: char| c == ',' || c.is_whitespace()) {
                "matrix" if n.len() == 6 => Matrix([n[0], n[1], n[2], n[3], n[4], n[5]]),
                "translate" => Self::moved(or(0, 0.0), or(1, 0.0)),
                "scale" => Matrix([or(0, 1.0), 0.0, 0.0, or(1, or(0, 1.0)), 0.0, 0.0]),
                "rotate" => {
                    let (x, y) = (or(1, 0.0), or(2, 0.0));
                    Self::moved(x, y).of(Self::turned(or(0, 0.0))).of(Self::moved(-x, -y))
                }
                "skewX" => Matrix([1.0, 0.0, or(0, 0.0).to_radians().tan(), 1.0, 0.0, 0.0]),
                "skewY" => Matrix([1.0, or(0, 0.0).to_radians().tan(), 0.0, 1.0, 0.0, 0.0]),
                _ => Self::SAME,
            };
            at.of(step)
        })
    }
}

/// A tag read: what it draws, in the units of `view`.
#[derive(Debug)]
pub(super) struct Drawing {
    view: [f32; 4],
    nodes: Vec<Node>,
    /// It names no color of its own, so its alpha tinted is all of it.
    pub(super) tinted: bool,
}

#[derive(Debug)]
enum Node {
    Shape(Shape),
    Layer(Layer),
}

/// Drawn apart, then laid over what is under it.
#[derive(Debug)]
struct Layer {
    opacity: f32,
    masks: Vec<Mask>,
    nodes: Vec<Node>,
}

#[derive(Debug)]
struct Mask {
    /// It hides by its alpha (`<clipPath>`), not by how dark it is.
    alpha: bool,
    nodes: Vec<Node>,
}

#[derive(Debug)]
struct Shape {
    path: String,
    at: Matrix,
    rule: FillRule,
    fill: Option<Ink>,
    stroke: Option<(Ink, Pen)>,
}

#[derive(Clone, Debug)]
struct Ink {
    paint: Paint,
    alpha: f32,
}

#[derive(Clone, Debug)]
enum Paint {
    /// The tag names none: the current color, or black among others the picture names.
    Unnamed,
    Current,
    Color(u32),
    Gradient(Rc<Gradient>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Cap {
    Butt,
    Round,
    Square,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Join {
    Miter,
    Round,
    Bevel,
}

#[derive(Clone, Debug)]
struct Pen {
    width: f32,
    cap: Cap,
    join: Join,
    miter: f32,
    dashes: Vec<f32>,
    dash_offset: f32,
}

#[derive(Clone, Copy, Debug)]
enum Spread {
    Pad,
    Repeat,
    Reflect,
}

#[derive(Debug)]
struct Gradient {
    line: Line,
    /// Its numbers are parts of the box of the shape.
    boxed: bool,
    at: Matrix,
    spread: Spread,
    /// Where, the color (none is the current one), alpha.
    stops: Vec<(f32, Option<u32>, f32)>,
}

#[derive(Debug)]
enum Line {
    Linear(Point, Point),
    /// Middle, radius, focus.
    Radial(Point, f32, Point),
}

impl Drawing {
    pub(super) fn read(markup: &str) -> Option<Self> {
        let root = Tag::read(markup)?;
        let view = root.view().unwrap_or_else(|| {
            let side = |name, other| root.get(name).and_then(|v| length(v, other)).filter(|v| *v > 0.0).unwrap_or(other);
            [0.0, 0.0, side("width", 300.0), side("height", 150.0)]
        });
        let mut ids = HashMap::new();
        let mut rules = Vec::new();
        root.walk(&mut |tag| {
            if let Some(id) = tag.get("id") {
                ids.entry(id).or_insert(tag);
            }
            if tag.name == "style" {
                rules.extend(rules_of(tag.text));
            }
        });
        let mut reader = Reader { view, ids, rules, base: Style::default(), uses: 0 };
        let props = reader.props(&root);
        reader.base.apply_all(&props);
        let mut nodes = Vec::new();
        let base = reader.base.clone();
        reader.group(&root, &base, Matrix::SAME, For::Sight, &mut nodes);
        let colored = any_paint(&nodes, &|p| matches!(p, Paint::Color(_) | Paint::Gradient(_)));
        name_paints(&mut nodes, if colored { Paint::Color(0) } else { Paint::Current });
        let tinted = !colored && !masks_follow_the_color(&nodes);
        Some(Self { view, nodes, tinted })
    }

    /// Premultiplied red, green, blue and alpha of a `w` by `h` picture turned by `degrees`.
    pub(super) fn paint(&self, w: u32, h: u32, degrees: f32, color: u32) -> Vec<[f32; 4]> {
        let (cw, ch) = ((w * SS) as f32, (h * SS) as f32);
        let middle = Matrix::moved(cw / 2.0, ch / 2.0);
        let at = middle.of(Matrix::turned(degrees)).of(Matrix::fit(self.view, [-cw / 2.0, -ch / 2.0, cw, ch]));
        let mut sheet = Sheet::new(w, h);
        sheet.nodes(&self.nodes, at, color);
        sheet.pixels
    }
}

fn any_paint(nodes: &[Node], is: &dyn Fn(&Paint) -> bool) -> bool {
    nodes.iter().any(|node| match node {
        Node::Shape(shape) => shape.fill.iter().chain(shape.stroke.iter().map(|(ink, _)| ink)).any(|ink| is(&ink.paint)),
        Node::Layer(layer) => any_paint(&layer.nodes, is),
    })
}

fn masks_follow_the_color(nodes: &[Node]) -> bool {
    let current = |p: &Paint| match p {
        Paint::Gradient(gradient) => gradient.stops.iter().any(|stop| stop.1.is_none()),
        _ => matches!(p, Paint::Current),
    };
    nodes.iter().any(|node| match node {
        Node::Shape(_) => false,
        Node::Layer(layer) => {
            layer.masks.iter().any(|mask| !mask.alpha && any_paint(&mask.nodes, &current)) || masks_follow_the_color(&layer.nodes)
        }
    })
}

fn name_paints(nodes: &mut [Node], paint: Paint) {
    for node in nodes {
        match node {
            Node::Shape(shape) => {
                for ink in shape.fill.iter_mut().chain(shape.stroke.iter_mut().map(|(ink, _)| ink)) {
                    if matches!(ink.paint, Paint::Unnamed) {
                        ink.paint = paint.clone();
                    }
                }
            }
            Node::Layer(layer) => name_paints(&mut layer.nodes, paint.clone()),
        }
    }
}

// ---- The markup ----

#[derive(Debug, Default)]
struct Tag<'a> {
    name: &'a str,
    attributes: Vec<(&'a str, &'a str)>,
    children: Vec<Tag<'a>>,
    text: &'a str,
}

impl<'a> Tag<'a> {
    /// The first `<svg>` of `markup` and all it holds.
    fn read(markup: &'a str) -> Option<Tag<'a>> {
        let mut open = vec![Tag::default()];
        let mut rest = markup;
        while let Some(start) = rest.find('<') {
            let (text, tail) = rest.split_at(start);
            if !text.trim().is_empty() {
                open.last_mut()?.text = text;
            }
            if let Some(comment) = tail.strip_prefix("<!--") {
                rest = comment.split_once("-->")?.1;
                continue;
            }
            if let Some(data) = tail.strip_prefix("<![CDATA[") {
                let (text, after) = data.split_once("]]>")?;
                open.last_mut()?.text = text;
                rest = after;
                continue;
            }
            let end = end_of_tag(tail)?;
            let inside = &tail[1..end];
            rest = &tail[end + 1..];
            if inside.starts_with(['?', '!']) {
                continue;
            }
            if inside.starts_with('/') {
                close(&mut open);
                continue;
            }
            let whole = inside.strip_suffix('/');
            open.push(Self::opened(whole.unwrap_or(inside)));
            if whole.is_some() {
                close(&mut open);
            }
        }
        while open.len() > 1 {
            close(&mut open);
        }
        open.pop()?.children.into_iter().find(|tag| tag.name == "svg")
    }

    fn opened(inside: &'a str) -> Tag<'a> {
        let (name, mut rest) = inside.split_once(char::is_whitespace).unwrap_or((inside, ""));
        let mut attributes = Vec::new();
        while let Some((name, tail)) = rest.split_once('=') {
            let tail = tail.trim_start();
            let Some(quote) = tail.chars().next().filter(|c| matches!(c, '"' | '\'')) else { break };
            let Some((value, after)) = tail[1..].split_once(quote) else { break };
            attributes.push((name.trim(), value.trim()));
            rest = after;
        }
        Tag { name: name.strip_prefix("svg:").unwrap_or(name), attributes, ..Tag::default() }
    }

    fn get(&self, name: &str) -> Option<&'a str> {
        self.attributes.iter().find(|(n, _)| *n == name).map(|(_, value)| *value)
    }

    fn href(&self) -> Option<&'a str> {
        self.get("href").or_else(|| self.get("xlink:href"))?.strip_prefix('#')
    }

    fn view(&self) -> Option<[f32; 4]> {
        let view: [f32; 4] = numbers_of(self.get("viewBox")?).try_into().ok()?;
        (view[2] > 0.0 && view[3] > 0.0).then_some(view)
    }

    fn walk<'t>(&'t self, see: &mut impl FnMut(&'t Tag<'a>)) {
        see(self);
        for child in &self.children {
            child.walk(see);
        }
    }
}

fn close(open: &mut Vec<Tag>) {
    if open.len() > 1 {
        let done = open.pop().expect("more than one");
        open.last_mut().expect("more than one").children.push(done);
    }
}

/// Where the `>` of the tag that `text` starts with is: outside quotes, and outside the brackets
/// a `<!DOCTYPE>` may have.
fn end_of_tag(text: &str) -> Option<usize> {
    let (mut quote, mut brackets) = (None, 0);
    let declares = text.starts_with("<!");
    text.char_indices().find_map(|(i, c)| {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '[') if declares => brackets += 1,
            (None, ']') if declares => brackets -= 1,
            (None, '>') if brackets <= 0 => return Some(i),
            _ => {}
        }
        None
    })
}

/// The rules of a `<style>`: one selector and its declarations each. What an `@media` holds is
/// left out.
fn rules_of(mut css: &str) -> Vec<(&str, &str)> {
    let mut rules = Vec::new();
    while let Some((selectors, rest)) = css.split_once('{') {
        let mut open = 1;
        let end = rest.find(|c| {
            open += (c == '{') as i32 - (c == '}') as i32;
            open == 0
        });
        let (body, after) = rest.split_at(end.unwrap_or(rest.len()));
        if !selectors.trim_start().starts_with('@') {
            rules.extend(selectors.split(',').map(|selector| (selector.trim(), body)));
        }
        css = after.strip_prefix('}').unwrap_or(after);
    }
    rules
}

fn declarations(css: &str) -> impl Iterator<Item = (&str, &str)> {
    css.split(';').filter_map(|part| part.split_once(':')).map(|(name, value)| {
        (name.trim(), value.trim().trim_end_matches("!important").trim_end())
    })
}

/// The numbers of a list, with their units left out.
fn numbers_of(text: &str) -> Vec<f32> {
    let mut lexer = Lexer { s: text.as_bytes(), i: 0 };
    let mut numbers = Vec::new();
    while let Some(number) = lexer.number() {
        numbers.push(number);
        while lexer.s.get(lexer.i).is_some_and(|c| c.is_ascii_alphabetic() || *c == b'%') {
            lexer.i += 1;
        }
    }
    numbers
}

/// A length, or a percentage of `whole`.
fn length(text: &str, whole: f32) -> Option<f32> {
    let number = *numbers_of(text).first()?;
    Some(if text.ends_with('%') { number / 100.0 * whole } else { number })
}

/// A part from 0 to 1, as `opacity` takes it.
fn part(text: &str) -> Option<f32> {
    length(text, 1.0).map(|part| part.clamp(0.0, 1.0))
}

/// A CSS color and its alpha.
fn color_of(text: &str) -> Option<(u32, f32)> {
    let text = text.trim().to_ascii_lowercase();
    if let Some(hex) = text.strip_prefix('#') {
        let value = u32::from_str_radix(hex, 16).ok()?;
        let wide = |v: u32| (v >> 8 & 15) * 0x11_0000 + (v >> 4 & 15) * 0x1100 + (v & 15) * 0x11;
        return match hex.len() {
            3 => Some((wide(value), 1.0)),
            4 => Some((wide(value >> 4), (value & 15) as f32 / 15.0)),
            6 => Some((value, 1.0)),
            8 => Some((value >> 8, (value & 255) as f32 / 255.0)),
            _ => None,
        };
    }
    if let Some((name, inside)) = text.split_once('(') {
        let words: Vec<&str> = inside.trim_end_matches(')').split([',', ' ', '/']).filter(|word| !word.is_empty()).collect();
        let [a, b, c, alpha @ ..] = words.as_slice() else { return None };
        let alpha = alpha.first().map_or(Some(1.0), |alpha| part(alpha))?;
        let channel = |v: f32| v.round().clamp(0.0, 255.0) as u32;
        let rgb = match name {
            "rgb" | "rgba" => [length(a, 255.0)?, length(b, 255.0)?, length(c, 255.0)?],
            "hsl" | "hsla" => {
                let (hue, s, l) = (length(a, 360.0)?, part(b)?, part(c)?);
                [0.0, 8.0, 4.0].map(|n| {
                    let k = (n + hue / 30.0).rem_euclid(12.0);
                    255.0 * (l - s * l.min(1.0 - l) * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0))
                })
            }
            _ => return None,
        };
        return Some((channel(rgb[0]) << 16 | channel(rgb[1]) << 8 | channel(rgb[2]), alpha));
    }
    if text == "transparent" {
        return Some((0, 0.0));
    }
    let mut names = include_str!("colors.txt").split_whitespace();
    while let (Some(name), Some(hex)) = (names.next(), names.next()) {
        if name == text {
            return Some((u32::from_str_radix(hex, 16).ok()?, 1.0));
        }
    }
    None
}

// ---- From tags to shapes ----

#[derive(Clone, Copy, Debug)]
enum Value<'a> {
    Unnamed,
    None,
    Current,
    Color(u32, f32),
    /// The id of a gradient, and what to use without it.
    Url(&'a str, Option<(u32, f32)>),
}

impl<'a> Value<'a> {
    fn read(text: &'a str) -> Option<Self> {
        if let Some(rest) = text.strip_prefix("url(") {
            let (id, after) = rest.split_once(')')?;
            return Some(Value::Url(id_of(id)?, color_of(after)));
        }
        match text {
            "none" => Some(Value::None),
            _ if text.eq_ignore_ascii_case("currentcolor") => Some(Value::Current),
            _ => color_of(text).map(|(color, alpha)| Value::Color(color, alpha)),
        }
    }
}

fn id_of(url: &str) -> Option<&str> {
    url.trim_matches(|c: char| c == '"' || c == '\'' || c.is_whitespace()).strip_prefix('#')
}

/// What children take from their holder.
#[derive(Clone, Debug)]
struct Style<'a> {
    fill: Value<'a>,
    fill_alpha: f32,
    rule: FillRule,
    clip_rule: FillRule,
    stroke: Value<'a>,
    stroke_alpha: f32,
    pen: Pen,
    color: Option<u32>,
    hidden: bool,
}

impl Default for Style<'_> {
    fn default() -> Self {
        let pen = Pen { width: 1.0, cap: Cap::Butt, join: Join::Miter, miter: 4.0, dashes: Vec::new(), dash_offset: 0.0 };
        Self {
            fill: Value::Unnamed,
            fill_alpha: 1.0,
            rule: FillRule::NonZero,
            clip_rule: FillRule::NonZero,
            stroke: Value::None,
            stroke_alpha: 1.0,
            pen,
            color: None,
            hidden: false,
        }
    }
}

impl<'a> Style<'a> {
    fn apply_all(&mut self, props: &[(&'a str, &'a str)]) {
        for (name, value) in props {
            self.apply(name, value);
        }
    }

    fn apply(&mut self, name: &str, value: &'a str) {
        fn put<T>(slot: &mut T, value: Option<T>) {
            if let Some(value) = value {
                *slot = value;
            }
        }
        let rule = || if value == "evenodd" { FillRule::EvenOdd } else { FillRule::NonZero };
        match name {
            _ if value == "inherit" => {}
            "fill" => put(&mut self.fill, Value::read(value)),
            "fill-opacity" => put(&mut self.fill_alpha, part(value)),
            "fill-rule" => self.rule = rule(),
            "clip-rule" => self.clip_rule = rule(),
            "stroke" => put(&mut self.stroke, Value::read(value)),
            "stroke-opacity" => put(&mut self.stroke_alpha, part(value)),
            "stroke-width" => put(&mut self.pen.width, length(value, 1.0)),
            "stroke-linecap" => {
                self.pen.cap = match value {
                    "round" => Cap::Round,
                    "square" => Cap::Square,
                    _ => Cap::Butt,
                }
            }
            "stroke-linejoin" => {
                self.pen.join = match value {
                    "round" => Join::Round,
                    "bevel" => Join::Bevel,
                    _ => Join::Miter,
                }
            }
            "stroke-miterlimit" => put(&mut self.pen.miter, length(value, 1.0)),
            "stroke-dasharray" => self.pen.dashes = numbers_of(value),
            "stroke-dashoffset" => put(&mut self.pen.dash_offset, length(value, 1.0)),
            "color" => self.color = color_of(value).map(|(color, _)| color),
            "visibility" => self.hidden = value != "visible",
            _ => {}
        }
    }
}

/// What the shapes being read are for.
#[derive(Clone, Copy, PartialEq)]
enum For {
    Sight,
    Mask,
    Clip,
}

struct Reader<'t, 'a> {
    view: [f32; 4],
    ids: HashMap<&'a str, &'t Tag<'a>>,
    rules: Vec<(&'a str, &'a str)>,
    base: Style<'a>,
    /// How deep in tags that others point to: they may point at themselves.
    uses: usize,
}

const MOST_USES: usize = 12;

fn last<'a>(props: &[(&str, &'a str)], name: &str) -> Option<&'a str> {
    props.iter().rev().find(|(n, _)| *n == name).map(|(_, value)| *value)
}

impl<'t, 'a> Reader<'t, 'a> {
    /// The attributes and CSS of `tag`, what wins last.
    fn props(&self, tag: &Tag<'a>) -> Vec<(&'a str, &'a str)> {
        let mut props = tag.attributes.clone();
        for (selector, body) in &self.rules {
            let hit = match selector.split_at_checked(1) {
                Some((".", class)) => tag.get("class").is_some_and(|all| all.split_whitespace().any(|one| one == class)),
                Some(("#", id)) => tag.get("id") == Some(id),
                _ => *selector == tag.name,
            };
            if hit {
                props.extend(declarations(body));
            }
        }
        props.extend(tag.get("style").into_iter().flat_map(declarations));
        for moved in tag.children.iter().filter(|child| matches!(child.name, "animate" | "set") && child.get("fill") == Some("freeze")) {
            let end = moved.get("values").and_then(|all| all.rsplit(';').map(str::trim).find(|v| !v.is_empty())).or_else(|| moved.get("to"));
            props.extend(moved.get("attributeName").zip(end));
        }
        props
    }

    fn node(&mut self, tag: &'t Tag<'a>, holder: &Style<'a>, at: Matrix, what: For, out: &mut Vec<Node>) {
        let props = self.props(tag);
        if last(&props, "display") == Some("none") {
            return;
        }
        let mut style = holder.clone();
        style.apply_all(&props);
        let at = last(&props, "transform").map_or(at, |text| at.of(Matrix::read(text)));
        let mut nodes = Vec::new();
        match tag.name {
            "g" | "a" => self.group(tag, &style, at, what, &mut nodes),
            "svg" => self.group(tag, &style, at.of(self.placed(tag, &props)), what, &mut nodes),
            "use" => self.used(tag, &props, &style, at, what, &mut nodes),
            _ => {
                if let Some(path) = self.path(tag.name, &props) {
                    nodes.extend(self.shape(path, &style, at, what).map(Node::Shape));
                }
            }
        }
        if nodes.is_empty() {
            return;
        }
        let opacity = last(&props, "opacity").and_then(part).unwrap_or(1.0);
        let mut masks = Vec::new();
        for (name, holder) in [("clip-path", "clipPath"), ("mask", "mask")] {
            let id = last(&props, name).and_then(|value| id_of(value.strip_prefix("url(")?.split_once(')')?.0));
            masks.extend(id.and_then(|id| self.mask(id, holder, at)));
        }
        if opacity < 1.0 || !masks.is_empty() {
            out.push(Node::Layer(Layer { opacity, masks, nodes }));
        } else {
            out.append(&mut nodes);
        }
    }

    fn group(&mut self, tag: &'t Tag<'a>, style: &Style<'a>, at: Matrix, what: For, out: &mut Vec<Node>) {
        for child in &tag.children {
            self.node(child, style, at, what, out);
        }
    }

    fn used(&mut self, tag: &'t Tag<'a>, props: &[(&str, &str)], style: &Style<'a>, at: Matrix, what: For, out: &mut Vec<Node>) {
        let Some(&shown) = tag.href().and_then(|id| self.ids.get(id)) else { return };
        if self.uses == MOST_USES {
            return;
        }
        self.uses += 1;
        if shown.name == "symbol" {
            let mut style = style.clone();
            style.apply_all(&self.props(shown));
            self.group(shown, &style, at.of(self.placed(shown, props)), what, out);
        } else {
            let [x, y] = ["x", "y"].map(|name| last(props, name).and_then(|v| length(v, 0.0)).unwrap_or(0.0));
            self.node(shown, style, at.of(Matrix::moved(x, y)), what, out);
        }
        self.uses -= 1;
    }

    /// Where the insides of a tag with a `viewBox` go, by the `x`, `y`, `width` and `height` of `props`.
    fn placed(&self, tag: &Tag, props: &[(&str, &str)]) -> Matrix {
        let of = |name, whole, other| last(props, name).and_then(|v| length(v, whole)).unwrap_or(other);
        let [.., w, h] = self.view;
        let (x, y) = (of("x", w, 0.0), of("y", h, 0.0));
        match tag.view() {
            Some(view) => Matrix::fit(view, [x, y, of("width", w, w), of("height", h, h)]),
            None => Matrix::moved(x, y),
        }
    }

    fn mask(&mut self, id: &str, name: &str, at: Matrix) -> Option<Mask> {
        let tag = *self.ids.get(id).filter(|tag| tag.name == name)?;
        if self.uses == MOST_USES {
            return None;
        }
        self.uses += 1;
        let props = self.props(tag);
        let mut style = self.base.clone();
        style.apply_all(&props);
        let clips = name == "clipPath";
        let at = last(&props, "transform").map_or(at, |text| at.of(Matrix::read(text)));
        let mut nodes = Vec::new();
        self.group(tag, &style, at, if clips { For::Clip } else { For::Mask }, &mut nodes);
        self.uses -= 1;
        Some(Mask { alpha: clips || last(&props, "mask-type") == Some("alpha"), nodes })
    }

    /// The outline of a basic shape as the `d` of a path.
    fn path(&self, name: &str, props: &[(&str, &str)]) -> Option<String> {
        let [.., vw, vh] = self.view;
        let given = |name, whole| last(props, name).and_then(|v| length(v, whole));
        let x = |name| given(name, vw).unwrap_or(0.0);
        let y = |name| given(name, vh).unwrap_or(0.0);
        let oval = |rx: f32, ry: f32| {
            let (cx, cy) = (x("cx"), y("cy"));
            let (left, right) = (cx - rx, cx + rx);
            (rx > 0.0 && ry > 0.0).then(|| format!("M{right} {cy}A{rx} {ry} 0 0 1 {left} {cy}A{rx} {ry} 0 0 1 {right} {cy}Z"))
        };
        match name {
            "path" => last(props, "d").map(|d| d.trim_start_matches("path(").trim_matches(['"', '\'', ')']).to_string()),
            "circle" => oval(x("r"), x("r")),
            "ellipse" => oval(x("rx"), y("ry")),
            "line" => Some(format!("M{} {}L{} {}", x("x1"), y("y1"), x("x2"), y("y2"))),
            "polyline" => last(props, "points").map(|points| format!("M{points}")),
            "polygon" => last(props, "points").map(|points| format!("M{points}Z")),
            "rect" => {
                let (x, y, w, h) = (x("x"), y("y"), x("width"), y("height"));
                if w <= 0.0 || h <= 0.0 {
                    return None;
                }
                let (rx, ry) = (given("rx", vw), given("ry", vh));
                let rx_ = rx.or(ry).unwrap_or(0.0).clamp(0.0, w / 2.0);
                let ry_ = ry.or(rx).unwrap_or(0.0).clamp(0.0, h / 2.0);
                let (r, b) = (x + w, y + h);
                Some(if rx_ == 0.0 || ry_ == 0.0 {
                    format!("M{x} {y}H{r}V{b}H{x}Z")
                } else {
                    let arc = format!("A{rx_} {ry_} 0 0 1");
                    format!(
                        "M{} {y}H{}{arc} {r} {}V{}{arc} {} {b}H{}{arc} {x} {}V{}{arc} {} {y}Z",
                        x + rx_, r - rx_, y + ry_, b - ry_, r - rx_, x + rx_, b - ry_, y + ry_, x + rx_,
                    )
                })
            }
            _ => None,
        }
    }

    fn shape(&self, path: String, style: &Style<'a>, at: Matrix, what: For) -> Option<Shape> {
        if style.hidden {
            return None;
        }
        if what == For::Clip {
            let fill = Some(Ink { paint: Paint::Color(0), alpha: 1.0 });
            return Some(Shape { path, at, rule: style.clip_rule, fill, stroke: None });
        }
        let fill = self.ink(style.fill, style.fill_alpha, style, what);
        let stroke = self.ink(style.stroke, style.stroke_alpha, style, what).filter(|_| style.pen.width > 0.0);
        let stroke = stroke.map(|ink| (ink, style.pen.clone()));
        (fill.is_some() || stroke.is_some()).then_some(Shape { path, at, rule: style.rule, fill, stroke })
    }

    fn ink(&self, value: Value, alpha: f32, style: &Style, what: For) -> Option<Ink> {
        let current = style.color.map_or(Paint::Current, Paint::Color);
        let (paint, own) = match value {
            Value::None => return None,
            Value::Unnamed if what == For::Mask => (Paint::Color(0), 1.0),
            Value::Unnamed => (Paint::Unnamed, 1.0),
            Value::Current => (current, 1.0),
            Value::Color(color, own) => (Paint::Color(color), own),
            Value::Url(id, other) => match (self.gradient(id, style), other) {
                (Some(gradient), _) => (Paint::Gradient(Rc::new(gradient)), 1.0),
                (None, Some((color, own))) => (Paint::Color(color), own),
                (None, None) => return None,
            },
        };
        let alpha = alpha * own;
        (alpha > 0.0).then_some(Ink { paint, alpha })
    }

    fn gradient(&self, id: &str, style: &Style) -> Option<Gradient> {
        let first = *self.ids.get(id)?;
        // A gradient takes what it does not say from the one it points to.
        let mut chain = vec![first];
        while let Some(&next) = chain.last().and_then(|tag| tag.href()).and_then(|id| self.ids.get(id)) {
            if chain.len() == MOST_USES {
                break;
            }
            chain.push(next);
        }
        let get = |name: &str| chain.iter().find_map(|tag| last(&self.props(tag), name));
        let boxed = get("gradientUnits") != Some("userSpaceOnUse");
        let [.., vw, vh] = if boxed { [0.0, 0.0, 1.0, 1.0] } else { self.view };
        let of = |name, whole: f32, other: f32| get(name).and_then(|v| length(v, whole)).unwrap_or(other * whole);
        let line = match first.name {
            "linearGradient" => Line::Linear((of("x1", vw, 0.0), of("y1", vh, 0.0)), (of("x2", vw, 1.0), of("y2", vh, 0.0))),
            "radialGradient" => {
                let (cx, cy) = (of("cx", vw, 0.5), of("cy", vh, 0.5));
                let focus = |name, whole, other| get(name).and_then(|v| length(v, whole)).unwrap_or(other);
                Line::Radial((cx, cy), of("r", ((vw * vw + vh * vh) / 2.0).sqrt(), 0.5), (focus("fx", vw, cx), focus("fy", vh, cy)))
            }
            _ => return None,
        };
        let holder = chain.iter().find(|tag| tag.children.iter().any(|child| child.name == "stop"))?;
        let mut from = 0.0f32;
        let stops = holder.children.iter().filter(|child| child.name == "stop").map(|stop| {
            let props = self.props(stop);
            from = last(&props, "offset").and_then(part).unwrap_or(0.0).max(from);
            let alpha = last(&props, "stop-opacity").and_then(part).unwrap_or(1.0);
            match last(&props, "stop-color").map(Value::read) {
                Some(Some(Value::Current)) => (from, last(&props, "color").and_then(color_of).map(|c| c.0).or(style.color), alpha),
                Some(Some(Value::Color(color, own))) => (from, Some(color), alpha * own),
                _ => (from, Some(0), alpha),
            }
        });
        Some(Gradient {
            line,
            boxed,
            at: get("gradientTransform").map_or(Matrix::SAME, Matrix::read),
            spread: match get("spreadMethod") {
                Some("repeat") => Spread::Repeat,
                Some("reflect") => Spread::Reflect,
                _ => Spread::Pad,
            },
            stops: stops.collect(),
        })
    }
}

// ---- Drawing ----

/// Half the width of the finest line the samples of a sheet can hold: a finer one is drawn this
/// wide and fainter.
const THINNEST: f32 = 0.5;

struct Sheet {
    w: u32,
    h: u32,
    pixels: Vec<[f32; 4]>,
}

/// The pixels of a sheet that a shape may touch.
#[derive(Clone, Copy)]
struct Area {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

impl Sheet {
    fn new(w: u32, h: u32) -> Self {
        Self { w, h, pixels: vec![[0.0; 4]; (w * h) as usize] }
    }

    fn nodes(&mut self, nodes: &[Node], at: Matrix, color: u32) {
        for node in nodes {
            match node {
                Node::Shape(shape) => self.shape(shape, at, color),
                Node::Layer(layer) => self.layer(layer, at, color),
            }
        }
    }

    fn layer(&mut self, layer: &Layer, at: Matrix, color: u32) {
        let mut own = Sheet::new(self.w, self.h);
        own.nodes(&layer.nodes, at, color);
        for mask in &layer.masks {
            let mut shown = Sheet::new(self.w, self.h);
            shown.nodes(&mask.nodes, at, color);
            for (pixel, [r, g, b, a]) in own.pixels.iter_mut().zip(shown.pixels) {
                let keeps = if mask.alpha { a } else { 0.2126 * r + 0.7152 * g + 0.0722 * b };
                *pixel = pixel.map(|channel| channel * keeps);
            }
        }
        for (under, over) in self.pixels.iter_mut().zip(own.pixels) {
            lay(under, over.map(|channel| channel * layer.opacity));
        }
    }

    fn shape(&mut self, shape: &Shape, at: Matrix, color: u32) {
        let at = at.of(shape.at);
        let scale = at.scale();
        if scale <= 0.0 || !scale.is_finite() {
            return;
        }
        let lines = flatten(&shape.path, 0.2 / scale);
        let on_sheet = |lines: &[Subpath]| -> Vec<Subpath> {
            lines.iter().map(|sp| Subpath { points: sp.points.iter().map(|p| at.apply(*p)).collect(), closed: sp.closed }).collect()
        };
        let bounds = bounds_of(&lines);
        let filled = shape.fill.as_ref().map(|ink| (ink, on_sheet(&lines)));
        let stroked = shape.stroke.as_ref().map(|(ink, pen)| {
            let dashed = dashed(&lines, pen);
            (ink, pen, on_sheet(dashed.as_deref().unwrap_or(&lines)), (pen.width * scale / 2.0).max(THINNEST))
        });
        let thin = shape.stroke.as_ref().map_or(1.0, |(_, pen)| (pen.width * scale / 2.0 / THINNEST).min(1.0));
        // One color inside and around is one shape: a see-through one must not show the seam.
        let one = matches!((&filled, &stroked), (Some((a, _)), Some((b, pen, ..))) if a.same(b) && pen.dashes.is_empty() && thin == 1.0);
        if let Some((ink, lines)) = &filled {
            let reach = if one { stroked.as_ref().map_or(0.0, |(_, pen, _, r)| pen.reach(*r)) } else { 0.0 };
            self.cover(lines, reach, |cover, w, h, lines| {
                fill(cover, w, h, lines, shape.rule == FillRule::EvenOdd);
                if let Some((_, pen, _, r)) = stroked.as_ref().filter(|_| one) {
                    pen.draw(cover, w, h, lines, *r);
                }
            }, |x, y| ink.at(x, y, at, bounds, color));
        }
        if let Some((ink, pen, lines, r)) = stroked.as_ref().filter(|_| !one) {
            self.cover(lines, pen.reach(*r), |cover, w, h, lines| pen.draw(cover, w, h, lines, *r), |x, y| {
                ink.at(x, y, at, bounds, color).map(|channel| channel * thin)
            });
        }
    }

    /// Lays `ink` where `draw` covers, on the part of the sheet that `lines` reach.
    fn cover(
        &mut self,
        lines: &[Subpath],
        reach: f32,
        draw: impl FnOnce(&mut [f32], u32, u32, &[Subpath]),
        ink: impl Fn(f32, f32) -> [f32; 4],
    ) {
        let Some([left, top, right, bottom]) = bounds_of(lines) else { return };
        let ss = SS as f32;
        let low = |v: f32| ((v - reach) / ss - 1.0).floor().max(0.0);
        let high = |v: f32, most: u32| ((v + reach) / ss + 1.0).ceil().min(most as f32);
        let (x, y, r, b) = (low(left), low(top), high(right, self.w), high(bottom, self.h));
        if r <= x || b <= y {
            return;
        }
        let area = Area { x: x as u32, y: y as u32, w: (r - x) as u32, h: (b - y) as u32 };
        let near: Vec<Subpath> = lines
            .iter()
            .map(|sp| Subpath { points: sp.points.iter().map(|p| (p.0 - x * ss, p.1 - y * ss)).collect(), closed: sp.closed })
            .collect();
        let (cw, ch) = (area.w * SS, area.h * SS);
        let mut cover = vec![0.0f32; (cw * ch) as usize];
        draw(&mut cover, cw, ch, &near);
        for (i, part) in downsample(&cover, area.w, area.h).into_iter().enumerate().filter(|(_, part)| *part > 0.0) {
            let (px, py) = (area.x + i as u32 % area.w, area.y + i as u32 / area.w);
            let over = ink((px as f32 + 0.5) * ss, (py as f32 + 0.5) * ss).map(|channel| channel * part);
            lay(&mut self.pixels[(py * self.w + px) as usize], over);
        }
    }
}

fn lay(under: &mut [f32; 4], over: [f32; 4]) {
    for (channel, over_channel) in under.iter_mut().zip(over) {
        *channel = over_channel + *channel * (1.0 - over[3]);
    }
}

fn premultiplied(color: u32, alpha: f32) -> [f32; 4] {
    let channel = |shift: u32| (color >> shift & 255) as f32 / 255.0 * alpha;
    [channel(16), channel(8), channel(0), alpha]
}

fn bounds_of(lines: &[Subpath]) -> Option<[f32; 4]> {
    let mut points = lines.iter().flat_map(|sp| &sp.points);
    let &(x, y) = points.next()?;
    Some(points.fold([x, y, x, y], |[l, t, r, b], &(x, y)| [l.min(x), t.min(y), r.max(x), b.max(y)]))
}

impl Ink {
    fn same(&self, other: &Ink) -> bool {
        let paints = match (&self.paint, &other.paint) {
            (Paint::Current, Paint::Current) => true,
            (Paint::Color(a), Paint::Color(b)) => a == b,
            _ => false,
        };
        paints && self.alpha == other.alpha
    }

    /// Its color at a point of the sheet, premultiplied.
    fn at(&self, x: f32, y: f32, at: Matrix, bounds: Option<[f32; 4]>, color: u32) -> [f32; 4] {
        match &self.paint {
            Paint::Unnamed | Paint::Current => premultiplied(color, self.alpha),
            Paint::Color(own) => premultiplied(*own, self.alpha),
            Paint::Gradient(gradient) => gradient.at(x, y, at, bounds, color).map(|channel| channel * self.alpha),
        }
    }
}

impl Gradient {
    fn at(&self, x: f32, y: f32, at: Matrix, bounds: Option<[f32; 4]>, color: u32) -> [f32; 4] {
        let boxed = match bounds {
            Some([l, t, r, b]) if self.boxed => Matrix([r - l, 0.0, 0.0, b - t, l, t]),
            _ => Matrix::SAME,
        };
        let along = at.of(boxed).of(self.at).inverse().map_or(1.0, |back| self.along(back.apply((x, y))));
        let along = match self.spread {
            Spread::Pad => along.clamp(0.0, 1.0),
            Spread::Repeat => along.rem_euclid(1.0),
            Spread::Reflect => 1.0 - (along.rem_euclid(2.0) - 1.0).abs(),
        };
        let part = |stop: &(f32, Option<u32>, f32)| (premultiplied(stop.1.unwrap_or(color), 1.0), stop.2);
        let next = self.stops.iter().position(|stop| stop.0 > along).unwrap_or(self.stops.len());
        let (Some(from), to) = (self.stops.get(next.saturating_sub(1)), self.stops.get(next)) else { return [0.0; 4] };
        let ((a, a_alpha), (b, b_alpha)) = (part(from), part(to.unwrap_or(from)));
        let mix = to.map_or(0.0, |to| ((along - from.0) / (to.0 - from.0).max(1e-6)).clamp(0.0, 1.0));
        let alpha = a_alpha + (b_alpha - a_alpha) * mix;
        let channel = |i: usize| (a[i] + (b[i] - a[i]) * mix) * alpha;
        [channel(0), channel(1), channel(2), alpha]
    }

    /// How far along it a point of its own space is.
    fn along(&self, (x, y): Point) -> f32 {
        match self.line {
            Line::Linear(from, to) => {
                let (dx, dy) = (to.0 - from.0, to.1 - from.1);
                let long = dx * dx + dy * dy;
                if long > 0.0 { ((x - from.0) * dx + (y - from.1) * dy) / long } else { 1.0 }
            }
            Line::Radial(middle, r, focus) => {
                if r <= 0.0 {
                    return 1.0;
                }
                // A focus outside the circle counts as one on its edge.
                let (fx, fy) = (focus.0 - middle.0, focus.1 - middle.1);
                let pull = (r * 0.999 / (fx * fx + fy * fy).sqrt()).min(1.0);
                let (fx, fy) = (fx * pull, fy * pull);
                let (dx, dy) = (x - middle.0 - fx, y - middle.1 - fy);
                let (a, b, c) = (dx * dx + dy * dy, dx * fx + dy * fy, fx * fx + fy * fy - r * r);
                if a <= 0.0 { 0.0 } else { a / ((b * b - a * c).max(0.0).sqrt() - b).max(1e-9) }
            }
        }
    }
}

// ---- Strokes ----

impl Pen {
    /// How far from its line it may draw, for half a width of `r`.
    fn reach(&self, r: f32) -> f32 {
        r * if self.join == Join::Miter { self.miter.max(1.5) } else { 1.5 }
    }

    fn draw(&self, cover: &mut [f32], w: u32, h: u32, lines: &[Subpath], r: f32) {
        if self.cap == Cap::Round && self.join == Join::Round {
            for segment in lines.iter().flat_map(|sp| sp.segments()) {
                stroke_capsule(cover, w, h, segment, r);
            }
            return;
        }
        let mut pieces = Vec::new();
        for sp in lines {
            self.pieces(sp, r, &mut pieces);
        }
        fill(cover, w, h, &pieces, false);
    }

    /// The bands, joins and ends of a line, all wound one way so that they add up.
    fn pieces(&self, line: &Subpath, r: f32, out: &mut Vec<Subpath>) {
        let mut points = line.points.clone();
        points.dedup_by(|a, b| (a.0 - b.0).abs() + (a.1 - b.1).abs() < 1e-4);
        if line.closed && points.len() > 2 && points.first() == points.last() {
            points.pop();
        }
        let closed = line.closed && points.len() > 2;
        let mut put = |mut points: Vec<Point>| {
            let turn: f32 = (0..points.len()).map(|i| cross(points[i], points[(i + 1) % points.len()])).sum();
            if turn < 0.0 {
                points.reverse();
            }
            out.push(Subpath { points, closed: true });
        };
        let disc = |(x, y): Point| -> Vec<Point> {
            let n = ((r * 3.0).ceil() as usize).clamp(12, 64);
            (0..n).map(|i| (i as f32 / n as f32 * std::f32::consts::TAU).sin_cos()).map(|(s, c)| (x + r * c, y + r * s)).collect()
        };
        let n = points.len();
        let bands = if closed { n } else { n - 1 };
        let along = |i: usize| {
            let (a, b) = (points[i % n], points[(i + 1) % n]);
            let long = ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
            ((b.0 - a.0) / long * r, (b.1 - a.1) / long * r)
        };
        for i in 0..bands {
            let (mut a, mut b, (dx, dy)) = (points[i], points[(i + 1) % n], along(i));
            if !closed && self.cap == Cap::Square {
                if i == 0 {
                    a = (a.0 - dx, a.1 - dy);
                }
                if i + 1 == bands {
                    b = (b.0 + dx, b.1 + dy);
                }
            }
            put(vec![(a.0 - dy, a.1 + dx), (b.0 - dy, b.1 + dx), (b.0 + dy, b.1 - dx), (a.0 + dy, a.1 - dx)]);
        }
        if !closed && self.cap == Cap::Round {
            put(disc(points[0]));
            put(disc(points[n - 1]));
        }
        for i in if closed { 0..n } else { 1..n.max(2) - 1 } {
            let (p, before, after) = (points[i], along((i + n - 1) % n), along(i));
            if self.join == Join::Round {
                put(disc(p));
                continue;
            }
            // The gap opens on the side the line turns away from.
            let side = if cross(before, after) > 0.0 { 1.0 } else { -1.0 };
            let out_of = |(dx, dy): Point| (p.0 + dy * side, p.1 - dx * side);
            let (a, b) = (out_of(before), out_of(after));
            let half = (((1.0 + (before.0 * after.0 + before.1 * after.1) / (r * r)) / 2.0).max(0.0)).sqrt();
            if self.join == Join::Miter && half * self.miter >= 1.0 {
                let (mx, my) = ((a.0 + b.0) / 2.0 - p.0, (a.1 + b.1) / 2.0 - p.1);
                put(vec![p, a, (p.0 + mx / (half * half), p.1 + my / (half * half)), b]);
            } else {
                put(vec![p, a, b]);
            }
        }
    }
}

fn cross(a: Point, b: Point) -> f32 {
    a.0 * b.1 - a.1 * b.0
}

/// The dashes of `lines`; none when the pen has no dashes.
fn dashed(lines: &[Subpath], pen: &Pen) -> Option<Vec<Subpath>> {
    let whole: f32 = pen.dashes.iter().sum();
    if whole <= 0.0 || pen.dashes.iter().any(|dash| *dash < 0.0) {
        return None;
    }
    // An odd list is gone through twice, dashes and gaps swapped.
    let count = pen.dashes.len() * if pen.dashes.len() % 2 == 1 { 2 } else { 1 };
    let dash = |i: usize| pen.dashes[i % pen.dashes.len()];
    let round = whole * (count / pen.dashes.len()) as f32;
    let mut out = Vec::new();
    for sp in lines {
        let (mut i, mut left) = (0, pen.dash_offset.rem_euclid(round));
        while left >= dash(i) {
            left -= dash(i);
            i = (i + 1) % count;
        }
        let mut left = dash(i) - left;
        let mut on = if i % 2 == 0 { vec![sp.points[0]] } else { Vec::new() };
        for (a, b) in sp.segments() {
            let long = ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
            let mut done = 0.0;
            while long - done > left {
                done += left;
                let p = (a.0 + (b.0 - a.0) * done / long, a.1 + (b.1 - a.1) * done / long);
                if i % 2 == 0 {
                    on.push(p);
                    out.push(Subpath { points: std::mem::take(&mut on), closed: false });
                } else {
                    on = vec![p];
                }
                i = (i + 1) % count;
                left = dash(i).max(1e-3);
            }
            left -= long - done;
            if i % 2 == 0 {
                on.push(b);
            }
        }
        if on.len() > 1 {
            out.push(Subpath { points: on, closed: false });
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::super::Svg;
    use super::*;

    const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
    const NOTHING: [f32; 4] = [0.0; 4];

    /// The pixels of a tag whose `viewBox` is `side` wide, one unit each, with blue as the current color.
    fn drawn(side: u32, inside: &str) -> Vec<[f32; 4]> {
        let tag = format!("<svg viewBox='0 0 {side} {side}'>{inside}</svg>");
        Drawing::read(&tag).unwrap().paint(side, side, 0.0, 0x0000ff)
    }

    fn assert_same(a: &str, b: &str) {
        let far = drawn(24, a).into_iter().zip(drawn(24, b)).flat_map(|(a, b)| (0..4).map(move |i| (a[i] - b[i]).abs())).fold(0.0, f32::max);
        assert!(far < 0.02, "{far} between {a} and {b}");
    }

    #[test]
    fn a_tag_draws_what_its_paths_do() {
        const VIEW: [f32; 4] = [0.0, 0.0, 24.0, 24.0];
        const HOME: &str = "M10 20v-6h4v6h5v-8h3L12 3L2 12h3v8z";
        const FILLED: Svg = Svg::tag(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="1em" height="1em" viewBox="0 0 24 24"><path fill="currentColor" d="M10 20v-6h4v6h5v-8h3L12 3L2 12h3v8z"/></svg>"#,
        );
        assert_eq!(FILLED.coverage(20, 20, 0.0), Svg::filled(VIEW, FillRule::NonZero, &[HOME]).coverage(20, 20, 0.0));
        let lined = Svg::stroked(VIEW, 2.0, &["M20 6L9 17l-5-5", "M3 3h4"]).coverage(20, 20, 0.0);
        let paths = r#"<path d="M20 6L9 17l-5-5"/><path d="M3 3h4"/>"#;
        let pen = r#"fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round""#;
        for tag in [
            format!(r#"<svg viewBox="0 0 24 24" {pen}>{paths}</svg>"#),
            format!(r#"<?xml version="1.0"?><!-- <svg> --><svg viewBox="0 0 24 24"><title>Check</title><g {pen}>{paths}</g></svg>"#),
        ] {
            assert_eq!(Svg::from(tag).coverage(20, 20, 0.0), lined);
        }
    }

    #[test]
    fn a_picture_keeps_its_colors_and_the_rest_follows_the_current_one() {
        let half = |fill: &str| format!("<path {fill} d='M0 0h2v4h-2z'/>");
        assert_eq!(drawn(4, &half("fill='red'"))[0], RED);
        assert_eq!(drawn(4, &half("style='fill: #f00'"))[0], RED);
        assert_eq!(drawn(4, &half("fill='currentColor'"))[0], [0.0, 0.0, 1.0, 1.0]);
        assert_eq!(drawn(4, &half(""))[0], [0.0, 0.0, 1.0, 1.0]);
        // Among named colors, one that is not named is black, as everywhere.
        assert_eq!(drawn(4, &format!("{}<path fill='red' d='M2 0h2v4h-2z'/>", half("")))[0], [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(drawn(4, &half("fill='none'"))[0], NOTHING);
        let tinted = |inside: &str| Drawing::read(&format!("<svg viewBox='0 0 4 4'>{inside}</svg>")).unwrap().tinted;
        assert!(tinted(&half("fill='currentColor'")) && tinted(&half("")) && !tinted(&half("fill='red'")));
    }

    #[test]
    fn colors_are_read_as_css_writes_them() {
        for red in ["red", "#f00", "#FF0000", "#ff0000ff", "rgb(255, 0, 0)", "rgb(255 0 0)", "rgba(100%,0%,0%,1)", "hsl(0, 100%, 50%)"] {
            assert_eq!(color_of(red), Some((0xff0000, 1.0)), "{red}");
        }
        assert_eq!(color_of("rebeccapurple"), Some((0x663399, 1.0)));
        assert_eq!(color_of("rgb(0 0 0 / 50%)"), Some((0, 0.5)));
        assert_eq!(color_of("no-color"), None);
    }

    #[test]
    fn shapes_are_their_paths() {
        assert_same("<rect x='2' y='3' width='10' height='6'/>", "<path d='M2 3h10v6h-10z'/>");
        assert_same("<rect x='2' y='3' width='10' height='6' rx='2'/>", "<path d='M4 3h6a2 2 0 0 1 2 2v2a2 2 0 0 1-2 2h-6a2 2 0 0 1-2-2v-2a2 2 0 0 1 2-2z'/>");
        assert_same("<circle cx='12' cy='12' r='8'/>", "<ellipse cx='12' cy='12' rx='8' ry='8'/>");
        assert_same("<polygon points='2,2 20,2 20,20'/>", "<path d='M2 2H20V20Z'/>");
        assert_same("<g stroke='red' stroke-width='2'><line x1='2' y1='4' x2='20' y2='4'/></g>", "<path fill='red' d='M2 3h18v2h-18z'/>");
    }

    #[test]
    fn transforms_and_uses_move_what_they_hold() {
        let square = "<path d='M4 6h4v4h-4z'/>";
        assert_same("<g transform='translate(4 6) scale(2)'><path d='M0 0h2v2h-2z'/></g>", square);
        assert_same("<path transform='rotate(90 6 8)' d='M4 6h4v4h-4z'/>", square);
        assert_same("<path transform='matrix(1,0,0,1,4,6)' d='M0 0h4v4h-4z'/>", square);
        assert_same("<defs><path id='a' d='M0 0h4v4h-4z'/></defs><use href='#a' x='4' y='6'/>", square);
        assert_same("<symbol id='a' viewBox='0 0 1 1'><path d='M0 0h1v1h-1z'/></symbol><use href='#a' x='4' y='6' width='4' height='4'/>", square);
        // One that holds itself ends.
        drawn(4, "<g id='a'><use href='#a'/><path d='M0 0h4v4h-4z'/></g>");
    }

    #[test]
    fn ends_and_corners_of_a_line_are_as_asked() {
        let line = |more: &str| format!("<path d='M6 12h12' stroke='red' stroke-width='4' {more}/>");
        assert_same(&line(""), "<path fill='red' d='M6 10h12v4h-12z'/>");
        assert_same(&line("stroke-linecap='square'"), "<path fill='red' d='M4 10h16v4h-16z'/>");
        assert_same(&line("stroke-dasharray='4'"), "<path fill='red' d='M6 10h4v4h-4zM14 10h4v4h-4z'/>");
        let corner = |join: &str| format!("<path d='M4 20V4H20' fill='none' stroke='red' stroke-width='4' stroke-linejoin='{join}'/>");
        assert_same(&corner("miter"), "<path fill='red' d='M2 20V2H20V6H6V20Z'/>");
        assert_same(&corner("bevel"), "<path fill='red' d='M2 20V4L4 2H20V6H6V20Z'/>");
    }

    #[test]
    fn a_line_finer_than_a_sample_is_faint_and_there() {
        let pixels = drawn(24, "<path d='M0 12.3h24' stroke='red' stroke-width='.1'/>");
        let ink: f32 = pixels.iter().map(|pixel| pixel[3]).sum();
        assert!((ink - 2.4).abs() < 0.3, "{ink}");
    }

    #[test]
    fn layers_fade_clip_and_mask() {
        let red = "<path fill='red' d='M0 0h4v4h-4z'/>";
        assert_eq!(drawn(4, &format!("<g opacity='.5'>{red}{red}</g>"))[0], RED.map(|c| c * 0.5));
        let clip = drawn(4, &format!("<clipPath id='c'><path d='M0 0h2v4h-2z'/></clipPath><g clip-path='url(#c)'>{red}</g>"));
        assert_eq!((clip[0], clip[3]), (RED, NOTHING));
        let mask = drawn(4, &format!("<mask id='m'><path fill='#fff' d='M0 0h4v4h-4z'/><path d='M0 0h2v4h-2z'/></mask><g mask='url(#m)'>{red}</g>"));
        assert_eq!((mask[0], mask[3][3] > 0.99), (NOTHING, true));
    }

    #[test]
    fn a_gradient_runs_from_stop_to_stop() {
        let stops = "<stop stop-color='red'/><stop offset='1' stop-color='#00f'/>";
        let row = drawn(8, &format!("<linearGradient id='g'>{stops}</linearGradient><path fill='url(#g)' d='M0 0h8v8h-8z'/>"));
        assert!(row[0][0] > 0.9 && row[7][2] > 0.9 && (row[3][0] - 0.56).abs() < 0.02, "{:?}", &row[..8]);
        let round = drawn(8, &format!("<radialGradient id='g' cx='4' cy='4' r='4' gradientUnits='userSpaceOnUse'>{stops}</radialGradient><path fill='url(#g)' d='M0 0h8v8h-8z'/>"));
        assert!(round[4 * 8 + 4][0] > 0.8 && round[0][2] == 1.0);
    }

    #[test]
    fn rules_of_a_style_are_followed_but_not_those_of_a_media() {
        let css = "<style>.a{fill:red}@media (prefers-color-scheme: dark){.b{fill:lime}.a{fill:lime}}#c,.d{fill:red}</style>";
        for on in ["class='x a'", "id='c'", "class='d'"] {
            assert_eq!(drawn(4, &format!("{css}<path {on} d='M0 0h4v4h-4z'/>"))[0], RED, "{on}");
        }
    }

    #[test]
    #[should_panic(expected = "not a whole <svg> tag")]
    fn a_name_of_a_file_is_no_tag() {
        crate::svg("icons/home.svg", 20, 20);
    }
}
