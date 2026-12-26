//! The keys `on_key`, `on_window_key` and the window's key handlers are told, by name. They are
//! Windows virtual-key codes on every platform; a letter or a digit is its uppercase ASCII code
//! (`key::F`, `key::DIGIT_0`). The others go by their place on a US keyboard: what one types in
//! the layout in use is `vitreo::win::key_char`.

pub const BACKSPACE: u32 = 0x08;
pub const TAB: u32 = 0x09;
pub const ENTER: u32 = 0x0D;
pub const SHIFT: u32 = 0x10;
pub const CTRL: u32 = 0x11;
pub const ALT: u32 = 0x12;
pub const ESCAPE: u32 = 0x1B;
pub const SPACE: u32 = 0x20;
pub const PAGE_UP: u32 = 0x21;
pub const PAGE_DOWN: u32 = 0x22;
pub const END: u32 = 0x23;
pub const HOME: u32 = 0x24;
pub const LEFT: u32 = 0x25;
pub const UP: u32 = 0x26;
pub const RIGHT: u32 = 0x27;
pub const DOWN: u32 = 0x28;
pub const DELETE: u32 = 0x2E;
/// The Menu key.
pub const MENU: u32 = 0x5D;
pub const INSERT: u32 = 0x2D;
pub const DIGIT_0: u32 = 0x30;
pub const DIGIT_1: u32 = 0x31;
pub const DIGIT_9: u32 = 0x39;
pub const A: u32 = 0x41;
pub const B: u32 = 0x42;
pub const C: u32 = 0x43;
pub const D: u32 = 0x44;
pub const E: u32 = 0x45;
pub const F: u32 = 0x46;
pub const G: u32 = 0x47;
pub const H: u32 = 0x48;
pub const I: u32 = 0x49;
pub const J: u32 = 0x4A;
pub const K: u32 = 0x4B;
pub const L: u32 = 0x4C;
pub const M: u32 = 0x4D;
pub const N: u32 = 0x4E;
pub const O: u32 = 0x4F;
pub const P: u32 = 0x50;
pub const Q: u32 = 0x51;
pub const R: u32 = 0x52;
pub const S: u32 = 0x53;
pub const T: u32 = 0x54;
pub const U: u32 = 0x55;
pub const V: u32 = 0x56;
pub const W: u32 = 0x57;
pub const X: u32 = 0x58;
pub const Y: u32 = 0x59;
pub const Z: u32 = 0x5A;
pub const SUPER_LEFT: u32 = 0x5B;
pub const SUPER_RIGHT: u32 = 0x5C;
pub const NUMPAD_0: u32 = 0x60;
pub const NUMPAD_9: u32 = 0x69;
pub const NUMPAD_ADD: u32 = 0x6B;
pub const NUMPAD_SUBTRACT: u32 = 0x6D;
pub const F1: u32 = 0x70;
pub const F6: u32 = 0x75;
pub const F10: u32 = 0x79;
pub const F12: u32 = 0x7B;
/// `=` and `+` of the main keyboard.
pub const EQUALS: u32 = 0xBB;
pub const COMMA: u32 = 0xBC;
/// `-` of the main keyboard.
pub const MINUS: u32 = 0xBD;
pub const PERIOD: u32 = 0xBE;
/// `/` and `?`.
pub const SLASH: u32 = 0xBF;
