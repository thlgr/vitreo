use vitreo_core::{
    animate_bool, button, checkbox, color_scheme, column, label, local,
    look::{self, Palette},
    reactive, row, signal, slider, tabs, text, ColorScheme, Easing, Element, Signal, Transform,
    WhiteSpace,
};
use wasm_bindgen::prelude::*;
use web_sys::HtmlElement;

#[wasm_bindgen]
pub fn mount_demo(name: &str, host: HtmlElement) {
    match name {
        "hero" => vitreo_web::mount(host, true, demo_hero),
        "signals" => vitreo_web::mount(host, true, demo_signals),
        "repaint" => vitreo_web::mount(host, true, demo_repaint),
        "layout" => vitreo_web::mount(host, false, demo_layout),
        "keys" => vitreo_web::mount(host, true, demo_keys),
        "lazy" => vitreo_web::mount(host, false, demo_lazy),
        "easing" => vitreo_web::mount(host, false, demo_easing),
        _ => {}
    }
}

fn colors() -> Palette {
    match color_scheme() {
        ColorScheme::Light => look::LIGHT,
        ColorScheme::Dark => look::DARK,
    }
}

fn demo_hero() -> Element {
    let count = signal(0);
    column([
        text(move || count.get().to_string()).font_size(20),
        button("Add one", move || count.set(count.get() + 1)),
    ])
    .gap(8)
    .padding(16)
}

fn demo_signals() -> Element {
    let apples = signal(1);
    let pears = signal(1);
    let runs_a = signal(0u32);
    let runs_p = signal(0u32);
    let runs_t = signal(0u32);

    let line_a = text(move || {
        let v = apples.get();
        let n = runs_a.get_untracked() + 1;
        runs_a.set(n);
        format!("Apples: {v}   (ran {n}×)")
    });
    let line_p = text(move || {
        let v = pears.get();
        let n = runs_p.get_untracked() + 1;
        runs_p.set(n);
        format!("Pears: {v}   (ran {n}×)")
    });
    let line_t = text(move || {
        let v = apples.get() + pears.get();
        let n = runs_t.get_untracked() + 1;
        runs_t.set(n);
        format!("Total: {v}   (ran {n}×)")
    });

    column([
        column([label("Fruit bowl").font_weight(600), line_a, line_p, line_t]).gap(6),
        column([
            button("Add an apple", move || apples.set(apples.get() + 1)).stretch(),
            button("Add a pear", move || pears.set(pears.get() + 1)).stretch(),
            button("Set the same apples", move || apples.set(apples.get())).stretch(),
        ])
        .gap(8)
        .stretch(),
    ])
    .gap(12)
    .padding(16)
}

fn demo_repaint() -> Element {
    let clicks = signal(0);
    column([
        label("Settings").font_size(22).font_weight(600),
        label("This paragraph has nothing to do with the button, and stays untouched.")
            .white_space(WhiteSpace::Normal)
            .color(|| colors().soft),
        text(move || {
            let n = clicks.get();
            let word = if n == 1 { "time" } else { "times" };
            format!("You pressed it {n} {word}")
        }),
        button("Press me", move || clicks.set(clicks.get() + 1)),
    ])
    .gap(8)
    .padding(16)
}

fn demo_layout() -> Element {
    let (direction, align, justify) = (signal(0), signal(0), signal(0));
    let (flex_two, stretch_two) = (signal(false), signal(false));
    let (gap, pad) = (signal(8), signal(16));

    let stage = reactive(move || {
        let kid = |name: &str| {
            label(name)
                .padding_x(12)
                .padding_y(8)
                .background(|| colors().menu)
                .radius(6)
        };
        let mut two = kid("Two");
        if flex_two.get() {
            two = two.flex(1);
        }
        if stretch_two.get() {
            two = two.stretch();
        }
        let kids = [kid("One"), two, kid("Three")];
        let mut box_ = if direction.get() == 1 { row(kids) } else { column(kids) };
        box_ = box_
            .stretch()
            .height(200)
            .background(|| colors().fill)
            .radius(9)
            .gap(gap.get())
            .padding(pad.get());
        box_ = match align.get() {
            1 => box_.items_center(),
            2 => box_.items_end(),
            _ => box_,
        };
        match justify.get() {
            1 => box_.justify_center(),
            2 => box_.justify_between(),
            _ => box_,
        }
    });

    let choices = |at, names: &[&'static str]| tabs(at, names.iter().map(|name| (*name, column([]))));
    let amount = |name: &'static str, px: Signal<i32>| {
        row([
            text(move || format!("{name}: {}px", px.get())).width(110),
            slider(0, 20, px.get(), |_| {}).on_slide(move |v| px.set(v)).flex(1),
        ])
        .gap(8)
        .items_center()
        .stretch()
    };

    column([
        stage,
        column([
            choices(direction, &["column", "row"]),
            choices(align, &["items start", "items_center", "items_end"]),
            choices(justify, &["justify start", "justify_center", "justify_between"]),
        ]),
        checkbox("flex(1) on Two", flex_two),
        checkbox("stretch() on Two", stretch_two),
        amount("gap", gap),
        amount("padding", pad),
    ])
    .gap(8)
    .padding(16)
}

fn demo_keys() -> Element {
    let all = ["Ana", "Rui", "Eva", "Tom", "Mia", "Leo"];
    let people = signal(vec!["Ana".to_string(), "Rui".to_string(), "Eva".to_string(), "Tom".to_string()]);

    let list = column([]).gap(6).stretch().each(
        move || people.get(),
        |name| name.clone(),
        move |name| {
            let clicks = local(0u32);
            row([
                label(name).flex(1),
                text(move || {
                    let n = clicks.get();
                    format!("{n} {}", if n == 1 { "click" } else { "clicks" })
                })
                .color(|| colors().soft),
            ])
            .padding_x(12)
            .padding_y(8)
            .background(|| colors().fill)
            .radius(9)
            .stretch()
            .on_click(move || clicks.set(clicks.get() + 1))
        },
    );

    column([
        row([
            button("Shuffle", move || {
                people.update(|list| {
                    let odd: Vec<_> = list.iter().enumerate().filter(|(i, _)| i % 2 == 1).map(|(_, s)| s.clone()).collect();
                    let even: Vec<_> = list.iter().enumerate().filter(|(i, _)| i % 2 == 0).map(|(_, s)| s.clone()).collect();
                    *list = odd.into_iter().chain(even).collect();
                });
            }),
            button("Remove first", move || {
                people.update(|list| {
                    if !list.is_empty() {
                        list.remove(0);
                    }
                });
            }),
            button("Add first", move || {
                people.update(|list| {
                    if let Some(&next) = all.iter().find(|n| !list.iter().any(|p| p == *n)) {
                        list.insert(0, next.to_string());
                    }
                });
            }),
        ])
        .gap(8),
        list,
    ])
    .gap(12)
    .padding(16)
}

fn demo_lazy() -> Element {
    let page = signal(0usize);
    let total = 10_000usize;
    let window_rows = 8usize;

    let rows = column([]).gap(4).each(
        move || {
            let start = page.get();
            (start..(start + window_rows).min(total)).collect::<Vec<_>>()
        },
        |n| *n,
        |n| {
            label(format!("Row {}", n + 1))
                .padding_y(4)
                .padding_x(8)
                .background(|| colors().fill)
                .radius(6)
                .stretch()
        },
    );

    column([
        row([
            button("Up 100", move || page.set(page.get().saturating_sub(100))),
            button("Down 100", move || page.set((page.get() + 100).min(total - window_rows))),
            button("To 5,000", move || page.set(5000)),
        ])
        .gap(8),
        rows.stretch(),
    ])
    .gap(12)
    .padding(16)
}

fn demo_easing() -> Element {
    let there = signal(false);
    let curves = [
        ("Linear", Easing::Linear),
        ("Ease", Easing::Ease),
        ("EaseIn", Easing::EaseIn),
        ("EaseOut", Easing::EaseOut),
        ("EaseInOut", Easing::EaseInOut),
    ];

    let tracks: Vec<Element> = curves
        .into_iter()
        .map(|(name, easing)| {
            let progress = animate_bool(move || there.get(), 900, easing);
            let dot = column([])
                .size(14)
                .radius(7)
                .background(|| colors().accent)
                .transform(move || Transform::translate(progress.get() * 174.0, 0.0));
            row([
                label(name).width(92),
                column([dot])
                    .width(188)
                    .height(14)
                    .radius(7)
                    .background(|| colors().fill),
            ])
            .gap(8)
            .items_center()
        })
        .collect();

    column([
        column(tracks).gap(10),
        row([button("Go", move || there.set(!there.get()))]),
    ])
    .gap(16)
    .padding(16)
}
