use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use vitreo_core::element::{
    Align, ButtonNode, ChoiceKind, ChoiceNode, ContainerKind, ContainerNode, Element, GridTracks, Justify, ReactiveNode,
    ShowNode, SliderNode, TextAlign, TextNode, Track, WhiteSpace,
};
use vitreo_core::leaf::{Leaf, LeafNode};
use vitreo_core::style::BoxStyle;
use vitreo_core::look::{self, Look, Palette};
use vitreo_core::win::{set_web_color_scheme, set_web_hooks, WebWindow};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;
use vitreo_core::ColorScheme;
use web_sys::{Document, HtmlElement, HtmlInputElement, MediaQueryList, ShadowRootInit, ShadowRootMode, Window};

const SHADOW_CSS: &str = r#"
:host {
  all: initial;
  display: block;
  background: var(--window);
  color: var(--ink);
  font-family: "Segoe UI Variable Text", "Segoe UI", system-ui, -apple-system, sans-serif;
  font-size: 15px;
  line-height: 20px;
  user-select: none;
  -webkit-user-select: none;
  -webkit-font-smoothing: antialiased;
}
*, *::before, *::after {
  box-sizing: border-box;
  margin: 0;
  padding: 0;
}
input, textarea {
  user-select: text;
  -webkit-user-select: text;
}
button {
  font: inherit;
  line-height: 20px;
  color: inherit;
  background: none;
  border: 0;
  cursor: pointer;
  white-space: nowrap;
}
.bar {
  background: var(--fill);
  transition: background-color 140ms linear;
}
.bar:hover {
  background: var(--hover);
  transition-duration: 60ms;
}
button.bar:not(.choice):active {
  background: var(--press);
  transition: none;
}
.strip {
  background: var(--fill);
}
.choice {
  display: flex;
  align-items: center;
  gap: 10px;
  position: relative;
  white-space: nowrap;
}
.check, .switch {
  width: 100%;
}
.check::before, .switch::after {
  content: "";
  flex: none;
  width: 28px;
  height: 28px;
  border-radius: 6px;
  background: var(--off);
  transition: background-color 120ms linear;
}
.check::before {
  color: var(--mark);
  text-align: center;
  line-height: 28px;
}
.check[aria-checked=true]::before {
  content: "\2713";
}
.switch {
  justify-content: space-between;
}
.switch::after {
  width: 54px;
}
.switch::before {
  content: "";
  position: absolute;
  right: 36px;
  width: 22px;
  height: 20px;
  border-radius: 4px;
  background: var(--knob);
  transition: right 120ms linear, background-color 120ms linear;
}
.switch[aria-checked=true]::before {
  right: 8px;
  background: var(--accent);
}
.check[aria-checked=true]::before, .switch[aria-checked=true]::after, .tab[aria-selected=true] {
  background: var(--value);
}
.tab[aria-selected=true] {
  color: var(--mark);
}
.fills {
  -webkit-appearance: none;
  appearance: none;
  height: 36px;
  padding: 4px;
}
.fills::-webkit-slider-runnable-track {
  height: 100%;
  background: var(--value);
  clip-path: inset(0 calc((1 - var(--at)) * 100%) 0 0 round 6px);
}
.fills::-moz-range-track {
  height: 100%;
  background: var(--value);
  clip-path: inset(0 calc((1 - var(--at)) * 100%) 0 0 round 6px);
}
.fills::-webkit-slider-thumb {
  -webkit-appearance: none;
  width: 1px;
  height: 100%;
  opacity: 0;
}
.fills::-moz-range-thumb {
  width: 1px;
  border: 0;
  opacity: 0;
}
.vitreo-dom-patch {
  outline: 2px solid #f2bd55;
  outline-offset: 2px;
  border-radius: 3px;
  animation: vitreo-dom-flash 1.1s ease-out forwards;
}
@keyframes vitreo-dom-flash {
  0%, 40% {
    outline-color: #f2bd55;
    background-color: rgba(242, 189, 85, 0.28);
  }
  100% {
    outline-color: transparent;
    background-color: transparent;
  }
}
"#;

fn shadow_css() -> String {
    let vars = |p| colors(p).map(|(name, color)| format!("{name}: {};", hex_color(color))).concat();
    let (light, dark) = (vars(look::LIGHT), vars(look::DARK));
    format!(":host {{ --window: {}; {light} }}\n@media (prefers-color-scheme: dark) {{ :host {{ --window: {}; {dark} }} }}\n{SHADOW_CSS}", hex_color(look::LIGHT.window), hex_color(look::DARK.window))
}

fn colors(p: Palette) -> [(&'static str, u32); 9] {
    [
        ("--fill", p.fill), ("--hover", p.hover), ("--press", p.press), ("--value", p.value), ("--mark", p.mark),
        ("--off", p.off), ("--knob", p.knob), ("--accent", p.accent), ("--ink", p.ink),
    ]
}

struct Mounted {
    window: WebWindow,
    root: Element,
    host: HtmlElement,
    nodes: RefCell<HashMap<usize, DomEntry>>,
    highlight_updates: bool,
    on_patch: Option<Rc<dyn Fn(usize, &HtmlElement)>>,
    _listeners: RefCell<Vec<Closure<dyn FnMut(web_sys::Event)>>>,
}

struct DomEntry {
    dom: HtmlElement,
    last_text: Option<String>,
    click_bound: bool,
    slider_bound: bool,
}

thread_local! {
    static HOOKS_READY: Cell<bool> = const { Cell::new(false) };
    static ROOTS: RefCell<Vec<Rc<Mounted>>> = const { RefCell::new(Vec::new()) };
    static RAF_SCHEDULED: Cell<bool> = const { Cell::new(false) };
    static LAST_FRAME_MS: Cell<f64> = const { Cell::new(0.0) };
    static TIMERS: RefCell<HashMap<usize, (i32, Closure<dyn FnMut()>)>> = RefCell::new(HashMap::new());
    static NEXT_TIMER_ID: Cell<usize> = const { Cell::new(1) };
}

fn browser_window() -> Window {
    web_sys::window().expect("no global window")
}

fn document() -> Document {
    browser_window().document().expect("no document")
}

fn now_ms() -> f64 {
    browser_window()
        .performance()
        .map_or(0.0, |p| p.now())
}

fn now_us() -> u64 {
    (now_ms() * 1000.0).max(0.0) as u64
}

fn schedule_frame() {
    if RAF_SCHEDULED.replace(true) {
        return;
    }
    let cb = Closure::once(move |ts: f64| {
        RAF_SCHEDULED.set(false);
        let prev = LAST_FRAME_MS.replace(ts);
        let step = if prev > 0.0 { (ts - prev).clamp(1.0, 100.0) } else { 16.67 };
        let roots: Vec<Rc<Mounted>> = ROOTS.with(|r| r.borrow().clone());
        let mut keep_going = false;
        for m in roots {
            if m.window.tick(step) {
                keep_going = true;
            }
            m.sync_dom(true);
        }
        if keep_going {
            schedule_frame();
        }
    });
    let _ = browser_window().request_animation_frame(cb.as_ref().unchecked_ref());
    cb.forget();
}

fn web_after(ms: u32, f: Box<dyn FnOnce()>) {
    let mut f = Some(f);
    let cb = Closure::once(move || {
        if let Some(f) = f.take() {
            f();
        }
        schedule_frame();
    });
    let _ = browser_window().set_timeout_with_callback_and_timeout_and_arguments_0(
        cb.as_ref().unchecked_ref(),
        ms as i32,
    );
    cb.forget();
}

fn web_every(ms: u32, f: Box<dyn Fn()>) -> usize {
    let id = NEXT_TIMER_ID.with(|n| {
        let cur = n.get();
        n.set(cur + 1);
        cur
    });
    let cb = Closure::wrap(Box::new(move || {
        f();
        schedule_frame();
    }) as Box<dyn FnMut()>);
    let handle = browser_window()
        .set_interval_with_callback_and_timeout_and_arguments_0(
            cb.as_ref().unchecked_ref(),
            ms as i32,
        )
        .unwrap_or(0);
    TIMERS.with(|t| {
        t.borrow_mut().insert(id, (handle, cb));
    });
    id
}

fn web_stop(id: usize) {
    if let Some((handle, _cb)) = TIMERS.with(|t| t.borrow_mut().remove(&id)) {
        browser_window().clear_interval_with_handle(handle);
    }
}

fn ensure_hooks() {
    if !HOOKS_READY.replace(true) {
        set_web_hooks(now_us, schedule_frame, web_after, web_every, web_stop);
        if let Ok(Some(dark)) = browser_window().match_media("(prefers-color-scheme: dark)") {
            tell_scheme(&dark);
            let query = dark.clone();
            let changed = Closure::<dyn FnMut()>::new(move || tell_scheme(&query));
            dark.set_onchange(Some(changed.as_ref().unchecked_ref()));
            changed.forget();
            // The browser tells only a query somebody holds.
            std::mem::forget(dark);
        }
    }
}

fn tell_scheme(dark: &MediaQueryList) {
    set_web_color_scheme(if dark.matches() { ColorScheme::Dark } else { ColorScheme::Light });
}

/// Mounts a real `vitreo` `Element` tree into an actual HTML DOM container.
pub fn mount(
    host: HtmlElement,
    highlight_updates: bool,
    build: impl FnOnce() -> Element + 'static,
) {
    mount_with_observer(host, highlight_updates, None, build);
}

pub fn mount_with_observer(
    container: HtmlElement,
    highlight_updates: bool,
    on_patch: Option<Rc<dyn Fn(usize, &HtmlElement)>>,
    build: impl FnOnce() -> Element + 'static,
) {
    ensure_hooks();
    let w = container.client_width().max(320);
    let h = container.client_height().max(200);

    // Isolate vitreo's DOM from host page styles using a Shadow DOM by default.
    let shadow = match container.shadow_root() {
        Some(existing) => existing,
        None => container
            .attach_shadow(&ShadowRootInit::new(ShadowRootMode::Open))
            .expect("attachShadow"),
    };
    shadow.set_inner_html("");
    let style = document().create_element("style").expect("create style");
    style.set_text_content(Some(&shadow_css()));
    let host: HtmlElement = document()
        .create_element("div")
        .expect("create root div")
        .unchecked_into();
    let _ = shadow.append_child(&style);
    let _ = shadow.append_child(&host);

    let window = WebWindow::new(w, h);
    let root = window.with(build);
    window.mount(root.clone());

    let mounted = Rc::new(Mounted {
        window,
        root,
        host,
        nodes: RefCell::new(HashMap::new()),
        highlight_updates,
        on_patch,
        _listeners: RefCell::new(Vec::new()),
    });

    mounted.sync_dom(false);
    ROOTS.with(|r| r.borrow_mut().push(mounted));
}

fn elem_id(el: &Element) -> usize {
    match el {
        Element::Container(c) => Rc::as_ptr(c) as usize,
        Element::Show(s) => Rc::as_ptr(s) as usize,
        Element::Reactive(r) => Rc::as_ptr(r) as usize,
        Element::Leaf(l) => Rc::as_ptr(l) as *const () as usize,
    }
}

fn hex_color(c: u32) -> String {
    format!("#{:06x}", c & 0x00FF_FFFF)
}

fn rgba_color(c: u32, alpha: f32) -> String {
    let r = (c >> 16) & 0xFF;
    let g = (c >> 8) & 0xFF;
    let b = c & 0xFF;
    format!("rgba({r}, {g}, {b}, {:.3})", alpha.clamp(0.0, 1.0))
}

fn flash_dom(dom: &HtmlElement) {
    let list = dom.class_list();
    let _ = list.remove_1("vitreo-dom-patch");
    let _ = dom.offset_width();
    let _ = list.add_1("vitreo-dom-patch");
}

fn apply_box_style(dom: &HtmlElement, b: &BoxStyle, is_button: bool) {
    let s = dom.style();
    let _ = s.set_property("box-sizing", "border-box");

    if !b.shown.get() {
        let _ = s.set_property("display", "none");
        return;
    }

    if let Some(bg) = b.bg.get() {
        let a = b.bg_alpha.get();
        if a < 0.999 {
            let _ = s.set_property("background", &rgba_color(bg, a));
        } else {
            let _ = s.set_property("background", &hex_color(bg));
        }
    } else if !is_button {
        let _ = s.remove_property("background");
    }

    let classes = dom.class_list();
    let _ = classes.toggle_with_force("bar", matches!(b.look.get(), Look::Bar | Look::Row));
    let _ = classes.toggle_with_force("strip", b.look.get() == Look::Still);
    let ground = b.bg.get().filter(|_| b.bg_alpha.get() > 0.5).map(look::on);
    for (name, color) in colors(ground.unwrap_or(look::LIGHT)) {
        let _ = if ground.is_some() { s.set_property(name, &hex_color(color)) } else { s.remove_property(name).map(drop) };
    }

    if let Some(fg) = b.fg.get() {
        let _ = s.set_property("color", &hex_color(fg));
        let _ = s.set_property("--fg", &hex_color(fg));
    } else {
        let _ = if ground.is_some() { s.set_property("color", "var(--fg, var(--ink))") } else { s.remove_property("color").map(drop) };
        let _ = s.remove_property("--fg");
    }

    let op = b.opacity.get();
    if (op - 1.0).abs() > 0.001 {
        let _ = s.set_property("opacity", &format!("{op:.3}"));
    } else {
        let _ = s.remove_property("opacity");
    }

    let r = b.radius.get();
    if r > 0 {
        let _ = s.set_property("border-radius", &format!("{r}px"));
    } else {
        let _ = s.remove_property("border-radius");
    }

    let (pl, pt, pr, pb) = (b.pad_x.get(), b.pad_y.get(), b.pad_right.get(), b.pad_bottom.get());
    if pl != 0 || pt != 0 || pr != 0 || pb != 0 {
        let _ = s.set_property("padding", &format!("{pt}px {pr}px {pb}px {pl}px"));
    } else if !is_button {
        let _ = s.remove_property("padding");
    }

    let (mt, mr, mb, ml) = (
        b.margin_top.get(),
        b.margin_right.get(),
        b.margin_bottom.get(),
        b.margin_left.get(),
    );
    if mt != 0 || mr != 0 || mb != 0 || ml != 0 {
        let _ = s.set_property("margin", &format!("{mt}px {mr}px {mb}px {ml}px"));
    } else {
        let _ = s.remove_property("margin");
    }

    if let Some(w) = b.w.get() {
        let _ = s.set_property("width", &format!("{w}px"));
    } else {
        let _ = s.remove_property("width");
    }
    if let Some(h) = b.h.get() {
        let _ = s.set_property("height", &format!("{h}px"));
    } else {
        let _ = s.remove_property("height");
    }

    let flex = b.flex.get();
    if flex > 0 {
        let _ = s.set_property("flex", &format!("{flex} 1 0px"));
    } else {
        let _ = s.remove_property("flex");
    }

    if b.stretch.get() {
        let _ = s.set_property("align-self", "stretch");
    } else {
        let _ = s.remove_property("align-self");
    }

    if b.overflow_hidden.get() {
        let _ = s.set_property("overflow", "hidden");
    } else {
        let _ = s.remove_property("overflow");
    }

    if let Some((bw, bc)) = b.ring.get() {
        if bw > 0 {
            let _ = s.set_property("border", &format!("{bw}px solid {}", hex_color(bc)));
        }
    } else if !is_button {
        let _ = s.remove_property("border");
    }

    let t = b.transform.get();
    if !t.is_identity() {
        let _ = s.set_property(
            "transform",
            &format!("translate({:.2}px, {:.2}px) scale({:.4})", t.x, t.y, t.scale),
        );
    } else {
        let _ = s.remove_property("transform");
    }

    if b.pointer.get() || b.on_click.borrow().is_some() {
        let _ = s.set_property("cursor", "pointer");
    }

    let _ = dom.toggle_attribute_with_force("inert", b.disabled.get());
    if !b.pointer_events.get() {
        let _ = s.set_property("pointer-events", "none");
    } else {
        let _ = s.remove_property("pointer-events");
    }

    if b.no_select.get() {
        let _ = s.set_property("user-select", "none");
        let _ = s.set_property("-webkit-user-select", "none");
    } else if b.select.get().is_some() {
        let _ = s.set_property("user-select", "text");
        let _ = s.set_property("-webkit-user-select", "text");
    } else {
        let _ = s.remove_property("user-select");
        let _ = s.remove_property("-webkit-user-select");
    }

    if b.scroll.get().is_some() {
        let _ = s.set_property("overflow-y", "auto");
    }

    let gi = b.grid_item.get();
    if gi.col_start > 0 && gi.col_span > 1 {
        let _ = s.set_property("grid-column", &format!("{} / span {}", gi.col_start, gi.col_span));
    } else if gi.col_start > 0 {
        let _ = s.set_property("grid-column", &gi.col_start.to_string());
    } else if gi.col_span > 1 {
        let _ = s.set_property("grid-column", &format!("span {}", gi.col_span));
    }
    if gi.row_start > 0 && gi.row_span > 1 {
        let _ = s.set_property("grid-row", &format!("{} / span {}", gi.row_start, gi.row_span));
    } else if gi.row_start > 0 {
        let _ = s.set_property("grid-row", &gi.row_start.to_string());
    } else if gi.row_span > 1 {
        let _ = s.set_property("grid-row", &format!("span {}", gi.row_span));
    }
}

fn css_tracks(tracks: &GridTracks) -> String {
    match tracks {
        GridTracks::AutoFill(min) => format!("repeat(auto-fill, minmax({}px, 1fr))", (*min).max(1)),
        GridTracks::AutoFit(min) => format!("repeat(auto-fit, minmax({}px, 1fr))", (*min).max(1)),
        GridTracks::List(list) => list
            .iter()
            .map(|t| match *t {
                Track::Px(n) => format!("{}px", n.max(0)),
                Track::Fr(f) => format!("{f}fr"),
                Track::Auto => "auto".to_string(),
                Track::MinMax(min, fr) => format!("minmax({}px, {fr}fr)", min.max(0)),
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

impl Mounted {
    fn sync_dom(self: &Rc<Self>, animate_patches: bool) {
        let root_dom = self.render_element(&self.root, animate_patches);
        if let Some(dom) = root_dom {
            let same = self
                .host
                .first_child()
                .map_or(false, |first| first.is_same_node(Some(dom.as_ref())));
            if !same {
                self.host.set_inner_html("");
                let _ = self.host.append_child(&dom);
            }
        } else {
            self.host.set_inner_html("");
        }
    }

    fn render_element(
        self: &Rc<Self>,
        el: &Element,
        animate_patches: bool,
    ) -> Option<HtmlElement> {
        match el {
            Element::Container(c) => Some(self.render_container(c, animate_patches)),
            Element::Show(s) => self.render_show(s, animate_patches),
            Element::Reactive(r) => self.render_reactive(r, animate_patches),
            Element::Leaf(l) => Some(self.render_leaf(l, animate_patches)),
        }
    }

    fn render_show(self: &Rc<Self>, s: &Rc<ShowNode>, animate_patches: bool) -> Option<HtmlElement> {
        if !s.value.get() {
            return None;
        }
        self.render_element(&s.inner, animate_patches)
    }

    fn render_reactive(
        self: &Rc<Self>,
        r: &Rc<ReactiveNode>,
        animate_patches: bool,
    ) -> Option<HtmlElement> {
        let inner = r.inner.borrow().clone();
        self.render_element(&inner, animate_patches)
    }

    fn render_container(
        self: &Rc<Self>,
        c: &Rc<ContainerNode>,
        animate_patches: bool,
    ) -> HtmlElement {
        let id = Rc::as_ptr(c) as usize;
        let tag = match c.kind {
            ContainerKind::Flex | ContainerKind::Grid => "div",
            ContainerKind::Table => "table",
            ContainerKind::TableHead => "thead",
            ContainerKind::TableBody => "tbody",
            ContainerKind::TableRow => "tr",
            ContainerKind::TableHeaderCell => "th",
            ContainerKind::TableCell => "td",
        };
        let dom = self.get_or_create_dom(id, tag);
        let s = dom.style();
        let gap = c.gap.get();
        match c.kind {
            ContainerKind::Flex => {
                let _ = s.set_property("display", "flex");
                let _ = s.set_property("flex-direction", if c.vertical { "column" } else { "row" });
                if gap > 0 {
                    let _ = s.set_property("gap", &format!("{gap}px"));
                } else {
                    let _ = s.remove_property("gap");
                }
                let align = match c.align.get() {
                    Align::Start => "flex-start",
                    Align::Center => "center",
                    Align::End => "flex-end",
                };
                let _ = s.set_property("align-items", align);
                let justify = match c.justify.get() {
                    Justify::Start => "flex-start",
                    Justify::Center => "center",
                    Justify::Between => "space-between",
                };
                let _ = s.set_property("justify-content", justify);
            }
            ContainerKind::Grid => {
                let _ = s.set_property("display", "grid");
                let spec = c.grid.borrow();
                if let Some(cols) = spec.as_deref().and_then(|g| g.cols.as_ref()) {
                    let _ = s.set_property("grid-template-columns", &css_tracks(cols));
                }
                if let Some(rows) = spec.as_deref().and_then(|g| g.rows.as_ref()) {
                    let _ = s.set_property("grid-template-rows", &css_tracks(rows));
                }
                let cg = spec.as_deref().and_then(|g| g.col_gap).unwrap_or(gap);
                let rg = spec.as_deref().and_then(|g| g.row_gap).unwrap_or(gap);
                let _ = s.set_property("column-gap", &format!("{cg}px"));
                let _ = s.set_property("row-gap", &format!("{rg}px"));
                let align = match c.align.get() {
                    Align::Start => "stretch",
                    Align::Center => "center",
                    Align::End => "end",
                };
                let _ = s.set_property("align-items", align);
            }
            ContainerKind::Table => {
                let spec = c.grid.borrow();
                let cg = spec.as_deref().and_then(|g| g.col_gap).unwrap_or(gap);
                let rg = spec.as_deref().and_then(|g| g.row_gap).unwrap_or(gap);
                if cg == 0 && rg == 0 {
                    let _ = s.set_property("border-collapse", "collapse");
                } else {
                    let _ = s.set_property("border-collapse", "separate");
                    let _ = s.set_property("border-spacing", &format!("{cg}px {rg}px"));
                }
                let _ = s.set_property("width", "100%");
            }
            ContainerKind::TableHeaderCell | ContainerKind::TableCell => {
                let gi = c.grid_item.get();
                if gi.col_span > 1 {
                    let _ = dom.set_attribute("colspan", &gi.col_span.to_string());
                }
                if gi.row_span > 1 {
                    let _ = dom.set_attribute("rowspan", &gi.row_span.to_string());
                }
                if c.kind == ContainerKind::TableHeaderCell {
                    let _ = s.set_property("text-align", "left");
                }
            }
            ContainerKind::TableHead | ContainerKind::TableBody | ContainerKind::TableRow => {}
        }

        apply_box_style(&dom, &c.box_, false);
        self.bind_click(id, &dom, &c.box_);

        let desired: Vec<HtmlElement> = c
            .children
            .borrow()
            .iter()
            .filter_map(|child| self.render_element(child, animate_patches))
            .collect();
        sync_children(&dom, &desired);
        dom
    }

    fn render_leaf(
        self: &Rc<Self>,
        l: &Rc<LeafNode<dyn Leaf>>,
        animate_patches: bool,
    ) -> HtmlElement {
        let id = Rc::as_ptr(l) as *const () as usize;
        let any: &dyn Any = l.state.as_any();

        if let Some(text) = any.downcast_ref::<TextNode>() {
            let dom = self.get_or_create_dom(id, "div");
            let current = text.value.borrow().clone();
            let changed = self.nodes.borrow_mut().get_mut(&id).map_or(false, |entry| {
                let diff = entry.last_text.as_deref() != Some(&current);
                if diff {
                    entry.last_text = Some(current.clone());
                }
                diff
            });
            if changed {
                dom.set_text_content(Some(&current));
                if animate_patches {
                    if self.highlight_updates {
                        flash_dom(&dom);
                    }
                    if let Some(obs) = &self.on_patch {
                        obs(id, &dom);
                    }
                }
            }
            let s = dom.style();
            let _ = s.set_property("font-size", &format!("{}px", text.size.get()));
            let _ = s.set_property("font-weight", &text.weight.get().to_string());
            if text.italic.get() {
                let _ = s.set_property("font-style", "italic");
            }
            if text.strike.get() {
                let _ = s.set_property("text-decoration", "line-through");
            }
            let _ = s.set_property(
                "text-align",
                match text.align.get() {
                    TextAlign::Left => "left",
                    TextAlign::Center => "center",
                    TextAlign::Right => "right",
                },
            );
            let _ = s.set_property(
                "white-space",
                match text.white_space.get() {
                    WhiteSpace::NoWrap => "nowrap",
                    WhiteSpace::Normal => "normal",
                },
            );
            apply_box_style(&dom, &l.box_, false);
            self.bind_click(id, &dom, &l.box_);
            return dom;
        }

        if let Some(btn) = any.downcast_ref::<ButtonNode>() {
            let dom = self.get_or_create_dom(id, "button");
            let _ = dom.set_attribute("type", "button");
            if dom.text_content().as_deref() != Some(&btn.label) {
                dom.set_text_content(Some(&btn.label));
            }
            let s = dom.style();
            let _ = s.set_property("font-size", &format!("{}px", btn.size.get()));
            let _ = s.set_property("font-weight", &btn.weight.get().to_string());
            let _ = s.set_property("border", "0");
            let _ = s.set_property("cursor", "pointer");
            apply_box_style(&dom, &l.box_, true);
            self.bind_click(id, &dom, &l.box_);
            return dom;
        }

        if let Some(choice) = any.downcast_ref::<ChoiceNode>() {
            let dom = self.get_or_create_dom(id, "button");
            let _ = dom.set_attribute("type", "button");
            if dom.text_content().as_deref() != Some(&choice.label) {
                dom.set_text_content(Some(&choice.label));
            }
            let (class, role, state) = match choice.kind {
                ChoiceKind::Check => ("choice check", "checkbox", "aria-checked"),
                ChoiceKind::Switch => ("choice switch", "switch", "aria-checked"),
                ChoiceKind::Tab => ("choice tab", "tab", "aria-selected"),
                ChoiceKind::Item => ("choice", "menuitem", ""),
                ChoiceKind::Opener => ("choice", "button", "aria-expanded"),
                ChoiceKind::Close => ("choice", "button", ""),
            };
            dom.set_class_name(class);
            let _ = dom.set_attribute("role", role);
            if !state.is_empty() {
                let _ = dom.set_attribute(state, &choice.is_on().to_string());
            }
            let s = dom.style();
            let _ = s.set_property("font-size", &format!("{}px", choice.size.get()));
            let _ = s.set_property("font-weight", &choice.weight.get().to_string());
            apply_box_style(&dom, &l.box_, true);
            self.listen_click(id, &dom);
            return dom;
        }

        if let Some(sl) = any.downcast_ref::<SliderNode>() {
            let dom = self.get_or_create_dom(id, "input");
            let input: HtmlInputElement = dom.clone().unchecked_into();
            input.set_type("range");
            input.set_min(&sl.min.to_string());
            input.set_max(&sl.max.to_string());
            input.set_value(&sl.value.get().to_string());
            apply_box_style(&dom, &l.box_, false);
            let s = dom.style();
            let _ = dom.class_list().toggle_with_force("fills", sl.thumb_size.get() == 0);
            let at = (sl.value.get() - sl.min) as f32 / (sl.max - sl.min).max(1) as f32;
            let _ = s.set_property("--at", &format!("{at:.4}"));
            if sl.track.get() != look::AUTO {
                let _ = s.set_property("background", &hex_color(sl.track.get()));
                let _ = s.set_property("--value", &hex_color(sl.fill.get()));
            }

            let already = self.nodes.borrow().get(&id).map_or(true, |e| e.slider_bound);
            if !already {
                if let Some(entry) = self.nodes.borrow_mut().get_mut(&id) {
                    entry.slider_bound = true;
                }
                let mounted = Rc::clone(self);
                let leaf = Rc::clone(l);
                let input_clone = input.clone();
                let on_input = Closure::wrap(Box::new(move |_ev: web_sys::Event| {
                    if let Ok(v) = input_clone.value().parse::<i32>() {
                        mounted.window.with(|| {
                            if let Some(sl) = leaf.state.as_any().downcast_ref::<SliderNode>() {
                                sl.value.set(v);
                                if let Some(cb) = sl.on_slide.borrow().as_ref() {
                                    cb(v);
                                }
                            }
                        });
                        mounted.window.tick(16.67);
                        mounted.sync_dom(true);
                    }
                }) as Box<dyn FnMut(web_sys::Event)>);
                let _ = dom.add_event_listener_with_callback(
                    "input",
                    on_input.as_ref().unchecked_ref(),
                );
                self._listeners.borrow_mut().push(on_input);
            }
            return dom;
        }

        let dom = self.get_or_create_dom(id, "div");
        apply_box_style(&dom, &l.box_, false);
        self.bind_click(id, &dom, &l.box_);
        dom
    }

    fn get_or_create_dom(&self, id: usize, tag: &str) -> HtmlElement {
        if let Some(entry) = self.nodes.borrow().get(&id) {
            return entry.dom.clone();
        }
        let dom: HtmlElement = document()
            .create_element(tag)
            .expect("create_element")
            .unchecked_into();
        self.nodes.borrow_mut().insert(
            id,
            DomEntry {
                dom: dom.clone(),
                last_text: None,
                click_bound: false,
                slider_bound: false,
            },
        );
        dom
    }

    fn bind_click(self: &Rc<Self>, id: usize, dom: &HtmlElement, box_: &BoxStyle) {
        if box_.on_click.borrow().is_some() {
            self.listen_click(id, dom);
        }
    }

    fn listen_click(self: &Rc<Self>, id: usize, dom: &HtmlElement) {
        let already = self.nodes.borrow().get(&id).map_or(true, |e| e.click_bound);
        if already {
            return;
        }
        if let Some(entry) = self.nodes.borrow_mut().get_mut(&id) {
            entry.click_bound = true;
        }
        let mounted = Rc::clone(self);
        let root_ref = self.root.clone();
        let cb = Closure::wrap(Box::new(move |ev: web_sys::Event| {
            ev.stop_propagation();
            let hit = find_element(&root_ref, id);
            if let Some(el) = hit {
                mounted.window.with(|| {
                    invoke_click(&el);
                });
                let animating = mounted.window.tick(16.67);
                mounted.sync_dom(true);
                if animating {
                    schedule_frame();
                }
            }
        }) as Box<dyn FnMut(web_sys::Event)>);
        let _ = dom.add_event_listener_with_callback("click", cb.as_ref().unchecked_ref());
        self._listeners.borrow_mut().push(cb);
    }
}

fn find_element(el: &Element, target_id: usize) -> Option<Element> {
    if elem_id(el) == target_id {
        return Some(el.clone());
    }
    match el {
        Element::Container(c) => {
            for child in c.children.borrow().iter() {
                if let Some(found) = find_element(child, target_id) {
                    return Some(found);
                }
            }
            None
        }
        Element::Show(s) => find_element(&s.inner, target_id),
        Element::Reactive(r) => find_element(&r.inner.borrow(), target_id),
        Element::Leaf(_) => None,
    }
}

fn invoke_click(el: &Element) {
    match el {
        Element::Container(c) => {
            if let Some(f) = c.box_.on_click.borrow().as_ref() {
                f();
            }
        }
        Element::Leaf(l) => {
            l.state.press();
            if let Some(f) = l.box_.on_click.borrow().as_ref() {
                f();
            }
        }
        _ => {}
    }
}

fn sync_children(parent: &HtmlElement, desired: &[HtmlElement]) {
    for (idx, child) in desired.iter().enumerate() {
        let existing = parent.child_nodes().get(idx as u32);
        let same = existing
            .as_ref()
            .map_or(false, |n| n.is_same_node(Some(child.as_ref())));
        if !same {
            let _ = parent.insert_before(child, existing.as_ref());
        }
    }
    while parent.child_nodes().length() as usize > desired.len() {
        if let Some(last) = parent.last_child() {
            let _ = parent.remove_child(&last);
        } else {
            break;
        }
    }
}
