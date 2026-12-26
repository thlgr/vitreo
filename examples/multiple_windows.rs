#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(any(target_os = "windows", target_os = "linux"))]
fn main() -> std::io::Result<()> {
    use vitreo::{button, column, input, signal, text, Window};

    let count = signal(0);
    let build = move || {
        column([
            button("Add one", move || count.set(count.get() + 1)),
            button("Open another window", move || {
                vitreo::open(
                    Window::new("Vitreo counter details", [360, 220]).max_size([640, 480]),
                    move || {
                        column([
                            text(move || format!("Shared count: {}", count.get())),
                            input("note", "", "A note for this window"),
                            button("Add one", move || count.set(count.get() + 1)),
                        ])
                        .padding(24)
                        .gap(16)
                    },
                )
                .expect("open counter details");
            }),
            text(move || format!("Shared count: {}", count.get())),
            input("note", "", "A note for this window"),
        ])
        .padding(24)
        .gap(16)
    };

    let window = Window::new("Vitreo counter", [400, 260]).min_size([280, 220]);
    vitreo::run(window, build)
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn main() {}
