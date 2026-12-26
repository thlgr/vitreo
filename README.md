# vitreo

vitreo is a desktop UI library for Rust. You describe the interface using plain functions and signals, and the tree is built once at startup. When a signal changes, vitreo re-runs the closures that read it and repaints the parts of the window that were affected.

The library is still in beta (0.1), so parts of the API may change. Right now it works on Windows. Linux already has windowing, text, and image decoding, though it does not have a built-in renderer yet.

```rust
use vitreo::{button, column, label, signal, text, Element, Window};

fn app() -> Element {
    let count = signal(0);
    column([
        label("Counter"),
        text(move || count.get().to_string()),
        button("+", move || count.set(count.get() + 1)),
    ])
    .padding(16)
    .gap(8)
}

fn main() -> std::io::Result<()> {
    vitreo::run(Window::new("Counter", [420, 280]), app)
}
```

Here, `app` runs once when the window opens. `label` is static text, while `text` takes a closure and updates whenever `count` changes. Signals are `Copy`, so you can move them into closures without cloning. Create them during setup rather than inside reactive closures, since their storage stays allocated for the life of the process.

## Styling and controls

Most layout and visual methods follow CSS naming (`padding`, `gap`, `background`, `radius`, `width`, and so on) and accept either a fixed value or a closure. Passing a value sets it once, while a closure binds the property to any signals read inside it. Changes that only affect appearance skip layout altogether, and writing the same value again does nothing.

Built-in controls (`button`, `input`, `slider`, `checkbox`, `switch`, `tabs`, `menu`, `dialog`, and tooltips) come with a simple default look that adapts to the system light or dark theme. Setting any style property replaces only that part of the appearance. If your application needs more than one window, you can open additional ones with `vitreo::open` and share signals across them.

## Platforms and crates

The core crate (`vitreo-core`) depends only on `std` and contains the element tree, signals, layout, and event loop. Platform backends live in separate plugin crates behind Cargo features (`gpu`, `text`, and `images` are enabled by default):

- On Windows, `vitreo::run` uses Direct3D 11 (`vitreo-d3d11`), DirectWrite (`vitreo-directwrite`), and WIC/Direct2D (`vitreo-wic` with `vitreo-image`).
- On Linux, FreeType with Fontconfig (`vitreo-freetype`) and raster image decoding (`vitreo-image-rs` with `vitreo-image`) are included. Because there is no default renderer yet, `vitreo::run` returns an error unless you provide one through `vitreo::run_with` and `Plugins`.

If you want a smaller binary or different backends, you can disable default features or swap individual providers on `vitreo::default_plugins()`. To implement a custom renderer, see [examples/backend_contract.rs](examples/backend_contract.rs).

## Examples and documentation

On Windows, you can run the test suite and try an example with Cargo:

```sh
cargo test --workspace --lib -- --test-threads=1
cargo run --example multiple_windows
```

There is also a [calculator example](examples/calculator.rs) and a short [guide on structuring apps](guide.md). The full documentation site is in [docs/site](docs/site). Run `npm install` and `npm run dev` in that folder to browse it locally.

## License

MIT. See [LICENSE](LICENSE).
