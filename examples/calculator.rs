#![cfg_attr(windows, windows_subsystem = "windows")]

use vitreo::{button, color_scheme, column, grid, key, signal, text, win, ColorScheme, Element, TextAlign, Window};

const KEYS: &str = "C⌫%÷789×456−123+±0.=";
const DELETE: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M9 5h10a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H9l-7-7zM12 9.5l5 5M17 9.5l-5 5"/></svg>"#;

#[derive(Clone, Default, PartialEq)]
struct Calc {
    /// The number being typed. Empty while `value` is a result.
    entry: String,
    value: f64,
    /// Whether `value` came after the operator in `held`.
    given: bool,
    held: Option<(f64, char)>,
    /// What another `=` does again.
    repeat: Option<(char, f64)>,
    line: String,
}

impl Calc {
    fn press(&mut self, key: char) {
        if !self.value.is_finite() {
            *self = Calc::default();
        }
        match key {
            'C' => *self = Calc::default(),
            '0'..='9' | '.' => self.digit(key),
            '⌫' => self.erase(),
            '±' if self.value != 0.0 => {
                self.entry = match self.entry.strip_prefix('-') {
                    Some(rest) => rest.into(),
                    None if self.entry.is_empty() => String::new(),
                    None => format!("-{}", self.entry),
                };
                self.give(-self.value);
            }
            '%' => {
                self.entry.clear();
                let of = self.held.filter(|(_, op)| "+−".contains(*op)).map_or(1.0, |(a, _)| a);
                self.give(of * self.value / 100.0);
            }
            '=' => self.equals(),
            '+' | '−' | '×' | '÷' => self.operator(key),
            _ => {}
        }
    }

    fn give(&mut self, value: f64) {
        self.value = value;
        self.given = true;
        if self.held.is_none() {
            self.line.clear();
        }
    }

    fn digit(&mut self, key: char) {
        let digits = self.entry.chars().filter(char::is_ascii_digit).count();
        if digits == 12 || key == '.' && self.entry.contains('.') {
            return;
        }
        if self.entry.is_empty() || self.entry == "0" && key != '.' {
            self.entry = if key == '.' { "0".into() } else { String::new() };
        }
        self.entry.push(key);
        self.give(self.entry.parse().unwrap_or(0.0));
    }

    fn erase(&mut self) {
        if self.entry.pop().is_some() {
            if self.entry.is_empty() || self.entry == "-" {
                self.entry = "0".into();
            }
            self.give(self.entry.parse().unwrap_or(0.0));
        }
    }

    fn operator(&mut self, op: char) {
        if let (Some((a, held)), true) = (self.held, self.given) {
            self.run(a, held, self.value);
        }
        if self.value.is_finite() {
            self.line = format!("{} {op}", show(self.value));
            self.held = Some((self.value, op));
        }
        self.given = false;
        self.entry.clear();
    }

    fn equals(&mut self) {
        let again = self.repeat.map(|(op, b)| (self.value, op, b));
        if let Some((a, op, b)) = self.held.map(|(a, op)| (a, op, self.value)).or(again) {
            self.run(a, op, b);
            self.repeat = Some((op, b));
            self.held = None;
        }
        self.given = false;
        self.entry.clear();
    }

    fn run(&mut self, a: f64, op: char, b: f64) {
        self.line = format!("{} {op} {} =", show(a), show(b));
        self.value = match op {
            '+' => settle(a + b, a, b),
            '−' => settle(a - b, a, b),
            '×' => a * b,
            _ => a / b,
        };
    }

    fn display(&self) -> String {
        match self.value {
            v if v.is_nan() || v.is_infinite() && self.line.ends_with("÷ 0 =") => "Can't divide by zero".into(),
            v if v.is_infinite() => "Too large".into(),
            v if self.entry.is_empty() => show(v),
            _ => group(&self.entry),
        }
    }
}

/// Drops the digits that `a` and `b` are not exact to, so 0.1 + 0.2 - 0.3 is 0 and not 5.6e-17.
fn settle(sum: f64, a: f64, b: f64) -> f64 {
    let places = 14.0 - a.abs().max(b.abs()).log10().floor();
    format!("{sum:.*}", places.clamp(0.0, 300.0) as usize).parse::<f64>().unwrap_or(sum) + 0.0
}

fn show(value: f64) -> String {
    let rounded: f64 = format!("{value:.11e}").parse().unwrap_or(value);
    match rounded.abs() {
        size if size != 0.0 && !(1e-7..1e15).contains(&size) => format!("{rounded:e}").replace("e", " e"),
        _ => group(&rounded.to_string()),
    }
}

fn group(number: &str) -> String {
    let whole = number.find('.').unwrap_or(number.len());
    let first = number.starts_with('-') as usize;
    let mut out = String::new();
    for (i, c) in number.char_indices() {
        if i > first && i < whole && (whole - i) % 3 == 0 {
            out.push(',');
        }
        out.push(if c == '-' { '−' } else { c });
    }
    out
}

/// The key of the calculator that a key of the keyboard stands for.
fn typed(pressed: u32) -> Option<char> {
    match pressed {
        key::ENTER => Some('='),
        key::BACKSPACE => Some('⌫'),
        key::ESCAPE | key::DELETE => Some('C'),
        _ => match win::key_char(pressed, win::shift_down())? {
            '/' => Some('÷'),
            '*' => Some('×'),
            '-' => Some('−'),
            ',' => Some('.'),
            c => Some(c.to_ascii_uppercase()).filter(|c| KEYS.contains(*c)),
        },
    }
}

fn either(light: u32, dark: u32) -> u32 {
    if color_scheme() == ColorScheme::Dark { dark } else { light }
}

fn app() -> Element {
    let calc = signal(Calc::default());
    let press = move |key| calc.update(|c| c.press(key));

    let keypad = grid(KEYS.chars().map(move |key| {
        let face = if key == '⌫' { String::new() } else { key.to_string() };
        let face = button(&face, move || press(key)).font_size(22).stretch();
        match key {
            '=' => face
                .color(|| either(0xFFFFFF, 0x10131A))
                .background(|| either(0x1F5FBF, 0x8AB8F7))
                .background_hover(|| either(0x1A51A5, 0xA2C7F9)),
            '÷' | '×' | '−' | '+' => face.font_size(26).color(|| either(0x1F5FBF, 0x8AB8F7)),
            '⌫' => face.icon(DELETE).aria_label("Delete").color(|| either(0x545B66, 0xA7AEB9)),
            'C' | '%' | '±' => face.color(|| either(0x545B66, 0xA7AEB9)),
            _ => face,
        }
    }))
    .grid_cols(4)
    .grid_rows([vitreo::Track::Fr(1.0); 5])
    .gap(8);

    column([
        text(move || calc.with(|c| c.line.clone()))
            .font_size(15)
            .height(20)
            .color(|| either(0x545B66, 0xA7AEB9))
            .text_align(TextAlign::Right)
            .stretch(),
        column([text(move || calc.with(Calc::display))
            .font_size(move || {
                let letters = calc.with(Calc::display).chars().count() as i32;
                ((win::viewport().get().0 - 40) * 9 / 5 / letters.max(1)).clamp(18, 48)
            })
            .text_align(TextAlign::Right)
            .stretch()])
        .height(64)
        .justify_center()
        .stretch(),
        keypad.stretch().flex(1),
    ])
    .padding(16)
    .gap(8)
    .on_window_key(move |pressed| {
        if win::ctrl_down() {
            let copy = pressed == key::C;
            if copy {
                win::set_clipboard_text(&calc.with(|c| c.value.to_string()));
            }
            return copy;
        }
        typed(pressed).map(press).is_some()
    })
}

fn main() -> std::io::Result<()> {
    vitreo::run(Window::new("Calculator", [328, 480]).min_size([264, 400]).max_size([560, 800]), app)
}

#[cfg(test)]
mod tests {
    use super::Calc;

    fn after(keys: &str) -> (String, String) {
        let mut calc = Calc::default();
        keys.chars().filter(|c| *c != ' ').for_each(|key| calc.press(key));
        (calc.line.clone(), calc.display())
    }

    #[test]
    fn answers() {
        for (keys, answer) in [
            ("", "0"),
            ("007", "7"),
            ("1234567.50", "1,234,567.50"),
            (".5", "0.5"),
            ("1..5", "1.5"),
            ("1234567890123", "123,456,789,012"),
            ("2+3×4=", "20"),
            ("5+=", "10"),
            ("5+3===", "14"),
            ("5+3= 10=", "13"),
            ("5+−3=", "2"),
            ("0.1+0.2=", "0.3"),
            ("0.1+0.2−0.3=", "0"),
            ("1000000.1−1000000=", "0.1"),
            ("1÷3=", "0.333333333333"),
            ("1÷3×3=", "1"),
            ("200+10%=", "220"),
            ("200×10%=", "20"),
            ("50%", "0.5"),
            ("5±", "−5"),
            ("5±±", "5"),
            ("±", "0"),
            ("5±3", "−53"),
            ("9−5±=", "14"),
            ("2+3=±", "−5"),
            ("12⌫", "1"),
            ("5±⌫", "0"),
            ("2+3=⌫", "5"),
            ("2+3=7", "7"),
            ("5÷0=", "Can't divide by zero"),
            ("0÷0=", "Can't divide by zero"),
            ("5÷0+", "Can't divide by zero"),
            ("5÷0=7", "7"),
            ("5÷0=+2=", "2"),
            ("999999999999×999999999999=", "9.99999999998 e23"),
            ("1÷3C", "0"),
            ("0.000", "0.000"),
        ] {
            assert_eq!(after(keys).1, answer, "{keys}");
        }
    }

    #[test]
    fn line_above() {
        for (keys, line) in [
            ("12", ""),
            ("12×", "12 ×"),
            ("12×3", "12 ×"),
            ("12×3=", "12 × 3 ="),
            ("12×3==", "36 × 3 ="),
            ("2+3×", "5 ×"),
            ("2+3=7", ""),
            ("2+3=%", ""),
            ("5÷0+", "5 ÷ 0 ="),
        ] {
            assert_eq!(after(keys).0, line, "{keys}");
        }
    }
}
