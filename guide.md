# Building Apps with vitreo

`vitreo` runs your UI tree **once** and updates only the closures that read changing signals.

## 1. Entry point

Call `vitreo::run` for automatic platform defaults (Windows: DX11, DirectWrite, WIC; Linux has no renderer at the moment):

```rust
use vitreo::Window;

fn main() -> std::io::Result<()> {
    vitreo::run(Window::new("App", [960, 640]), app)
}
```

For minimal binaries or custom plugins, disable default features in `Cargo.toml` (`default-features = false, features = ["gpu", "text"]`) or call `vitreo::run_with(window, plugins, app)`. Use `--profile compact` for small executables.

## 2. Folder layout

```text
src/
├── main.rs        # plugins + vitreo::run_with
├── state.rs       # shared state (Copy structs of Signal<T>) + actions
├── theme.rs       # pub const colors and spacing
├── components/    # reusable UI pieces (no AppState dependency)
└── views/         # screens composed from state + components
```

## 3. State & signals

- **Shared state**: group related `Signal<T>` fields into `#[derive(Clone, Copy)]` structs with action methods.
- **Local UI state**: create `signal(...)` directly inside mounted components (dropdowns, toggles, drafts). Components run once at mount.
- **State of a row**: inside `reactive(...)`, `.bind(...)` and `.each(...)` views use `vitreo::local(value)`. It belongs to that closure (React's `useState`): a rebuild of the same row gives the same signal back, matched by the place in the source that asks and the order of the calls from there, and its storage is used again once the row is gone or a run did not ask. An element built one time and returned by later runs is made with `vitreo::once(|| ..)`. Values a row starts with are read with `vitreo::untracked(|| ..)`. Do not let a timer or a thread that outlives the row keep its handle.
- **Never call `signal()` inside re-running closures**: every re-run would leak a signal and reset state. State that must outlive a row (what is collapsed, drafts) goes in a parent signal or collection.
- **What happens when state changes** (saving, scrolling, telling another part) is not a view: `el.watch(move || value.get(), |now| ..)` runs before the next frame is laid out, only when the value changed and for as long as the element is in memory. `watch_any(read, run)` is for state too large to compare; `vitreo::watch(..).forever()` for the whole app. It does not run for the value at mount. To measure what the change lays out, `vitreo::win::defer` inside it.
- **Timers**: `vitreo::Timer` is one wait that can be taken back: `start(ms, f)` replaces the one before it (a debounce is a `start` per change), `every`, `stop`, `running`. It stops when the last clone is dropped; `el.keep(timer)` ties it to an element. A wait nobody takes back is `vitreo::win::after(ms, f)`.

## 4. Read signals in the smallest closure

Push `.get()` down to the tightest property or leaf closure so changes only repaint what changed:

```rust
// Bad: changing `selected` rebuilds every row
.each(move || state.items.get(), |i| i.id, move |item| {
    let bg = if state.selected.get() == Some(item.id) { SEL } else { BG };
    row([label(&item.name)]).background(bg)
})

// Good: only the two affected rows repaint; no relayout
.each(move || state.items.get(), |i| i.id, move |item| {
    let id = item.id;
    row([label(&item.name)])
        .background(move || if state.selected.get() == Some(id) { SEL } else { BG })
})
```

Prefer:
- `label("...")` for static text, `text(move || ...)` for reactive text.
- `.background(move || ...)` / `.color(move || ...)` over rebuilding elements.
- `.visible(move || ...)` over `reactive(move || if ...)` for toggling subtrees.

## 5. Components

Return `Element` so callers can chain layout and styling. Accept `impl Into<Property<T>>` for style props so callers can pass either a static value (zero binding overhead) or a closure:

```rust
use vitreo::{label, Element, Property};

pub fn badge(text: &str, bg: impl Into<Property<u32>>) -> Element {
    label(text).background(bg).padding_x(8).padding_y(4).radius(6)
}
```

- **When something breaks**: `vitreo::on_panic(|message, place| ...)` keeps the window alive after a panic in a handler, an update or a paint and tells the app, which shows its error page. `guarded(key, view, fallback)` keeps a failure in one part of the page to that part (React's error boundary) until `key()` changes. Both need `panic = "unwind"` in the profile.
- **Outside the window**: `vitreo::win::announce(text, polite)` has a screen reader say `text` (an ARIA live region) and `vitreo::win::set_badge(Some(Badge { .. }))` marks the taskbar entry. Windows only; no-ops elsewhere.
- **Keys** are named in `vitreo::key`, the marks among them by their place on a US keyboard. A shortcut that is a character asks what the key types in the user's layout: `vitreo::win::key_char(vk, shift) == Some('/')` (DOM `event.key`), and lets the key be while `vitreo::element::typing()`. A key goes to `set_key_capture` (recorders of shortcuts), the focused element's `.on_key`, its `.on_click` for Enter and Space, the `.on_key` of what holds it, then `.on_window_key` of what is shown, topmost first and never under a `.modal(..)`, then `set_global_key`. So a dialog closes itself with `.on_window_key(|vk| vk == key::ESCAPE && ..)`. A handler that returns true keeps the key from typing its character (DOM `preventDefault`), so a shortcut can focus an input at once.
- **Clicks**: `vitreo::click_count()` in an `.on_click` is DOM's `event.detail`: 2 for a double click, 0 from the keyboard or a screen reader. A press in a popup is not outside of what the popup was written in, for `.on_click_outside`.
- **Focus**: `.on_focus_change(|on| ..)` on an `input` or a `.focusable(..)` element is DOM's focus and blur. `vitreo::element::blur(); vitreo::settle();` commits a field before what it saves to changes. `focus(key)` may come before what it names is there: it waits up to a second for it to be shown, unless the focus goes elsewhere first, so no timer is needed after opening a dialog.
- **Ready-made controls**: `checkbox("Label", on)`, `switch("Label", on)`, `tabs(at, [("General", page), ..])`, `menu("File", [item("New", f).hint("Ctrl+N"), separator(), ..])` and `dialog(open, "Title", body, [button("Cancel", ..), button("Save", ..)])` work on signals you hold and come in the default look. The last button of a dialog is its main one, and closes it only if it sets `open` to false.
- **Modals of your own**: `.modal(move || open.get())` on the layer of a dialog, a sheet or a full-window page (the backdrop with the window in it) keeps the focus, Tab and window keys inside while it is open, tells screen readers so, and gives the focus back to what had it when it closes. Pass the open state, not the presence of its exit animation: what is behind works again as soon as it closes. `.restore_focus(false)` leaves the focus to the app. A `.focusable(..)` row takes the arrows with its own `.on_key`; `vitreo::element::focus_ring()` says which one shows the ring.
- **Where a menu opens**: `vitreo::event_rect()` is the element whose handler is running, by pointer or key: `at.set(vitreo::event_rect()); open.set(true)` in the trigger's `.on_click` or `.on_key` anchors a `.popover(move || at.get(), ..)`. Do not keep the trigger's `Element` for it: held by its own handler, it is never freed.
- **The window's state**: `vitreo::win::viewport()`, `focused()` and `maximized()` are signals.
- **Shadows**: `.box_shadow(..)` takes one `Shadow::new(color, alpha, blur, dx, dy)`, with `.spread(px)` and `.inset()`, or several as CSS lists them. A shadow may fall outside the holders of its box: it is drawn there, and stays put while a list beside it scrolls, unless one of them clips.
- **Borders** only paint, over the padding; `.border_box(w, color)` takes room inside the box, as a CSS border does.
- **Too tall for its place**: in a column with a `.max_height`, the child with `.flex(1)` gives way to the others and can be `.scrollable(..)`.
- **Too wide for its place**: `.scrollable_x(at)` on a column scrolls sideways; `at` (`Signal<ScrollX>`) says where it is and how wide the place and the content are, for a bar (`at.get().moved(dx)`) or `.fade_edges(move || at.get().fade(24))`.
- **Icons**: `svg(Svg::stroked(view, width, paths), w, h)` draws `<path>` data in the inherited color; `.rotate(move || degrees)` turns it. `Svg::coverage` is for pictures of several colors, `VectorCanvas` for charts.
- **Icons by name and SVG tags**: `svg` and `button(..).icon(..)` take a whole `"<svg ..>..</svg>"`. With `iconify = "0.3"` in the app's `Cargo.toml`, `button("Home", f).icon(iconify::svg!("mdi:home"))` works for every icon set of Iconify (`"pack:name"`); the icon is downloaded at the first compile. Give an icon-only button (`button("", f)`) an `.aria_label`.
- **A leaf crate's own properties** use `vitreo::own_key(n)` as the mask of `bind_property`.
- **Keyboard menus**: the Menu key and Shift+F10 open the `.on_context_menu` of the focused element, or of the nearest holder with one, at its bottom left corner.
- **Screen readers** (Windows, UI Automation): text, buttons, inputs, sliders, checkboxes, switches, tabs, menus, dialogs and anything with `.on_click` are told as they are, by the text inside or else by the `.tooltip`. Say the rest: `.aria_label("Close")` (a closure is read only when asked for), `.role(Role::Tab)`, `.aria_checked(move || ..)`, `.aria_expanded(move || ..)`, and `.role(Role::Hidden)` for what should not be told. The tree is made only when a reader asks; nothing is kept or updated otherwise.
- **Input methods**: their window opens at the caret of the focused `input`. Text drawn some other way says where with `vitreo::engine::set_ime_rect(|| ..)`.
- **Key releases**: `vitreo::engine::set_global_key_up(|vk| ..)` (Windows). **System light/dark**: read `color_scheme()` in a closure, as in `.background(|| if color_scheme() == ColorScheme::Dark { NIGHT } else { DAY })`, and it follows the system by itself (Windows, Linux, web).
- **Lists with a marked row** (menus, search results) mark the row under the pointer in `.on_pointer_move(..)`, not `.on_hover(..)`: hover also changes when the arrows scroll the list under a still pointer, and would take the mark from the keyboard.
- **Tooltips** follow their element while it scrolls or moves and close when it goes. `.tooltip_hoverable(..)` stays 100 ms after the pointer leaves and while the pointer is on it; `vitreo::tooltip_at(Some((rect, text)))` shows the window's tooltip for a place that is no element.
- **Part of an element copied its own way**: `.copy_as(|part| ..)` gets, besides the plain text, `part.leaves`: each text of the element with what is before the selection, in it and after it. `vitreo::selected_plain_text()` skips every `copy_as`.
- **Textarea grip**: `.resizable()` on a multiline `input` drags its height within `.auto_height(min, max)`.
- **A word read aloud**: `vitreo::set_reading(Some(Reading { .. }))` lights up one occurrence in a `.find_scope`, apart from `set_find`; `reading_rect()` says where it is.

## 6. Theme

`css` is a `const fn`. Start with constants—zero bindings at runtime:

```rust
use vitreo::css;

pub const BG: u32 = css("#1e1e1e");
pub const ACCENT: u32 = css("#5865f2");
```

Only wrap colors in `Signal<Theme>` if the app switches themes at runtime. What gets no color is in the default look: gray bars that read on whatever is behind them, light or dark as the system is.

A font chosen at run time is `.font_face(Face::named(&name))`, which keeps one copy of each name. `vitreo::text::set_ui_font` and `set_mono_font` can be called with windows open: they are laid out again. `vitreo::win::set_text_scale(1.125)` draws the whole window larger, as a web page whose root font size grows; layout sizes and pointer places stay in unscaled px (`vitreo::win::screen_px` tells how large to make a picture that stays sharp). A duration that is a setting goes in `animate_for`/`animate_bool_for`, which read it as each transition sets off. `vitreo::paints(skip)` lists the colors on screen with their rects, for a color picker.

## 7. Navigation

- **Fixed tabs/screens**: mount once and switch with `.visible(move || state.tab.get() == Tab::Home)`. Hidden subtrees skip updates and release render caches, while keeping scroll and input state.
- **Dynamic content**: use `.each(...)` for keyed lists and `reactive(move || ...)` only when the tree structure itself changes.
- **Fading edges** (CSS `mask-image`): `.fade_edges(EdgeFade::scroll(24))` on a scroll container fades its first and last 24 px while there is content past them; `EdgeFade::top/bottom/sides` fade fixed lengths, and a closure makes them reactive. What shows through is whatever is painted under the content, so it works over any background. Do not stack translucent strips to imitate it.
- **Into view** (DOM `scrollIntoView`): `el.scroll_into_view(ScrollTo::Nearest, margin)` scrolls the nearest `.scrollable` no further than it takes, `Start` brings the top to the top and `Center` to the middle; `list.scroll_child_into_view(index, ..)` also reaches rows an `.each_lazy` has not built. In a list with a marked row, write `.scroll_into_view_when(move || marked.get() == id, ScrollTo::Nearest, 0)` on the row and keep no handle to it.
- **Following a scroll**: something over a list that reads its position (a "to the end" button) changes on every step, and each change makes the window look over what may move with the list again. Put the answer in a signal of its own, `.watch(move || at.get() < end(), move |away| shown.set(away)).visible(move || shown.get())`, and only a new answer is a change.
- **Long lists** (a chat timeline, a log, a big table): use `.each_lazy(items, key, estimate, view)` on a column inside a `.scrollable`. A row is built only while it is within one view of what the window shows and dropped again three views away, so memory and build time follow the screen, not the list. `estimate(&item)` is the row's height in px until it is first built (it keeps its measured height afterwards); a close estimate keeps the scrollbar steady. The row view must be rebuildable from its item and signals alone: state kept only in the row's elements is gone when the row leaves (the row holding the keyboard focus stays, and no row leaves during a text selection or a drag). Give the list its width from its parent: a row that is not built has none.

```rust
column([])
    .each_lazy(move || state.messages.get(), |m| m.id, |m| 24 + m.lines * 20, move |m| message_row(state, m))
```
