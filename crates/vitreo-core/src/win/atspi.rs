//! Lazy AT-SPI2 accessibility provider over `libdbus-1.so.3`. Connects only when a screen reader
//! or AT-SPI accessibility bus is enabled on the session.

use std::cell::{Cell, RefCell};
use std::ffi::c_int;
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::dbus::{
    Conn, Msg, Reader, Writer, MSG_METHOD_CALL, TYPE_ARRAY, TYPE_STRUCT, TYPE_VARIANT,
};
use super::{all_window_ids, in_window, window_screen_origin, window_title_of};
use crate::access::{Node, Role, Tree};
use crate::window::Scoped;

const ROOT_PATH: &str = "/org/a11y/atspi/accessible/root";
const NULL_PATH: &str = "/org/a11y/atspi/null";
const REGISTRY_DEST: &str = "org.a11y.atspi.Registry";

const IFACE_ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const IFACE_APPLICATION: &str = "org.a11y.atspi.Application";
const IFACE_COMPONENT: &str = "org.a11y.atspi.Component";
const IFACE_ACTION: &str = "org.a11y.atspi.Action";
const IFACE_VALUE: &str = "org.a11y.atspi.Value";
const IFACE_TEXT: &str = "org.a11y.atspi.Text";
const IFACE_EDITABLE_TEXT: &str = "org.a11y.atspi.EditableText";
const IFACE_PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const IFACE_INTROSPECTABLE: &str = "org.freedesktop.DBus.Introspectable";

const EVENT_OBJECT: &str = "org.a11y.atspi.Event.Object";
const EVENT_WINDOW: &str = "org.a11y.atspi.Event.Window";

const ROLE_CHECK_BOX: u32 = 7;
const ROLE_COMBO_BOX: u32 = 11;
const ROLE_DIALOG: u32 = 16;
const ROLE_FRAME: u32 = 23;
const ROLE_IMAGE: u32 = 27;
const ROLE_LIST: u32 = 31;
const ROLE_LIST_ITEM: u32 = 32;
const ROLE_MENU: u32 = 33;
const ROLE_MENU_ITEM: u32 = 35;
const ROLE_PAGE_TAB: u32 = 37;
const ROLE_PAGE_TAB_LIST: u32 = 38;
const ROLE_PASSWORD_TEXT: u32 = 40;
const ROLE_PROGRESS_BAR: u32 = 42;
const ROLE_PUSH_BUTTON: u32 = 43;
const ROLE_RADIO_BUTTON: u32 = 44;
const ROLE_SLIDER: u32 = 51;
const ROLE_STATUS_BAR: u32 = 54;
const ROLE_TEXT: u32 = 61;
const ROLE_APPLICATION: u32 = 75;
const ROLE_HEADING: u32 = 83;
const ROLE_LINK: u32 = 88;
const ROLE_GROUPING: u32 = 99;
const ROLE_STATIC: u32 = 116;
const ROLE_SWITCH: u32 = 130;

const STATE_ACTIVE: u32 = 1;
const STATE_CHECKED: u32 = 4;
const STATE_EDITABLE: u32 = 7;
const STATE_ENABLED: u32 = 8;
const STATE_EXPANDABLE: u32 = 9;
const STATE_EXPANDED: u32 = 10;
const STATE_FOCUSABLE: u32 = 11;
const STATE_FOCUSED: u32 = 12;
const STATE_SELECTABLE: u32 = 22;
const STATE_SELECTED: u32 = 23;
const STATE_SENSITIVE: u32 = 24;
const STATE_SHOWING: u32 = 25;
const STATE_VISIBLE: u32 = 30;

const LIVE_POLITE: i32 = 1;
const LIVE_ASSERTIVE: i32 = 2;

const COORD_SCREEN: u32 = 0;

const KEEP: Duration = Duration::from_millis(100);

#[derive(Default)]
pub(crate) struct WindowState {
    tree: RefCell<Option<Kept>>,
    focus_key: RefCell<Option<String>>,
    focus_id: Cell<usize>,
}

struct Kept {
    tree: Rc<Tree>,
    epoch: u64,
    made: Instant,
}

const KEPT: Scoped<RefCell<Option<Kept>>> = Scoped::new(|w| &w.access.tree);
const FOCUS_KEY: Scoped<RefCell<Option<String>>> = Scoped::new(|w| &w.access.focus_key);
const FOCUS_ID: Scoped<Cell<usize>> = Scoped::new(|w| &w.access.focus_id);

struct Bus {
    conn: Conn,
    name: String,
    desktop: (String, String),
    fd: c_int,
}

#[derive(Default)]
struct State {
    tried: bool,
    bus: Option<Bus>,
}

thread_local! {
    static ATSPI: RefCell<State> = RefCell::new(State::default());
}

fn tree() -> Option<Rc<Tree>> {
    let epoch = crate::engine::epoch();
    let known = KEPT.with(|k| {
        k.borrow()
            .as_ref()
            .filter(|k| k.epoch == epoch && k.made.elapsed() < KEEP)
            .map(|k| k.tree.clone())
    });
    if known.is_some() {
        return known;
    }
    let tree = Rc::new(crate::access::tree(&super::super::root()?, super::size()));
    KEPT.set(Some(Kept { tree: tree.clone(), epoch, made: Instant::now() }));
    Some(tree)
}

fn discover_bus_address() -> Option<String> {
    if let Ok(addr) = std::env::var("AT_SPI_BUS_ADDRESS") {
        if !addr.is_empty() {
            return Some(addr);
        }
    }
    let session = Conn::session()?;
    let enabled = |prop: &str| -> bool {
        let Some(mut call) = Msg::method_call("org.a11y.Bus", "/org/a11y/bus", IFACE_PROPERTIES, "Get") else {
            return false;
        };
        {
            let mut w = call.write();
            w.str("org.a11y.Status");
            w.str(prop);
        }
        let Some(reply) = session.call(&call, 250) else { return false };
        let Some(mut r) = reply.read() else { return false };
        if r.arg_type() != TYPE_VARIANT {
            return false;
        }
        r.recurse().bool().unwrap_or(false)
    };
    if !enabled("ScreenReaderEnabled") && !enabled("IsEnabled") {
        return None;
    }
    let call = Msg::method_call("org.a11y.Bus", "/org/a11y/bus", "org.a11y.Bus", "GetAddress")?;
    let reply = session.call(&call, 500)?;
    reply.read()?.string().filter(|s| !s.is_empty())
}

fn connect_bus() -> Option<Bus> {
    let addr = discover_bus_address()?;
    let conn = Conn::open_bus(&addr)?;
    let name = conn.unique_name()?;
    let fd = conn.unix_fd()?;
    let mut desktop = (REGISTRY_DEST.to_string(), ROOT_PATH.to_string());
    if let Some(mut embed) = Msg::method_call(REGISTRY_DEST, ROOT_PATH, "org.a11y.atspi.Socket", "Embed") {
        {
            let mut w = embed.write();
            write_ref(&mut w, &name, ROOT_PATH);
        }
        if let Some(reply) = conn.call(&embed, 500) {
            if let Some(mut r) = reply.read() {
                if r.arg_type() == TYPE_STRUCT {
                    let mut s = r.recurse();
                    if let Some(bus_name) = s.string() {
                        if s.next() {
                            if let Some(path) = s.string() {
                                desktop = (bus_name, path);
                            }
                        }
                    }
                }
            }
        }
    }
    Some(Bus { conn, name, desktop, fd })
}

fn ensure_connected() -> bool {
    ATSPI.with(|cell| {
        let mut state = cell.borrow_mut();
        if !state.tried {
            state.tried = true;
            state.bus = connect_bus();
        }
        state.bus.is_some()
    })
}

pub(super) fn poll_fd() -> Option<c_int> {
    ATSPI.with(|cell| cell.borrow().bus.as_ref().map(|b| b.fd))
}

pub(super) fn shutdown() {
    ATSPI.with(|cell| {
        let mut state = cell.borrow_mut();
        state.bus = None;
        state.tried = false;
    });
}

fn window_path(xwin: u64) -> String {
    format!("/org/a11y/atspi/accessible/w{xwin}")
}

fn node_path(xwin: u64, id: usize) -> String {
    format!("/org/a11y/atspi/accessible/w{xwin}/{id}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PathTarget {
    Root,
    Window(u64),
    Node(u64, usize),
}

fn parse_path(path: &str) -> Option<PathTarget> {
    if path == ROOT_PATH {
        return Some(PathTarget::Root);
    }
    let rest = path.strip_prefix("/org/a11y/atspi/accessible/w")?;
    match rest.split_once('/') {
        None => Some(PathTarget::Window(rest.parse().ok()?)),
        Some((win, id)) => Some(PathTarget::Node(win.parse().ok()?, id.parse().ok()?)),
    }
}

fn write_ref(w: &mut Writer, bus: &str, path: &str) {
    w.container(TYPE_STRUCT, None, |s| {
        s.str(bus);
        s.object_path(path);
    });
}

fn emit_event(path: &str, iface: &str, member: &str, detail: &str, detail1: i32, detail2: i32, data_sig: &str, write_data: impl FnOnce(&mut Writer)) {
    ATSPI.with(|cell| {
        let state = cell.borrow();
        let Some(bus) = &state.bus else { return };
        let Some(mut sig) = Msg::signal(path, iface, member) else { return };
        {
            let mut w = sig.write();
            w.str(detail);
            w.i32(detail1);
            w.i32(detail2);
            w.container(TYPE_VARIANT, Some(data_sig), write_data);
            w.container(TYPE_ARRAY, Some("{sv}"), |_| {});
        }
        bus.conn.send(&sig);
        bus.conn.flush();
    });
}

pub(super) fn window_opened(xwin: u64) {
    if !ensure_connected() {
        return;
    }
    let path = window_path(xwin);
    let idx = all_window_ids().iter().position(|&id| id == xwin).unwrap_or(0) as i32;
    let bus_name = ATSPI.with(|cell| cell.borrow().bus.as_ref().map(|b| b.name.clone()).unwrap_or_default());
    emit_event(ROOT_PATH, EVENT_OBJECT, "ChildrenChanged", "add", idx, 0, "(so)", |v| {
        write_ref(v, &bus_name, &path);
    });
}

pub(super) fn window_closed(xwin: u64) {
    let connected = ATSPI.with(|cell| cell.borrow().bus.is_some());
    if !connected {
        return;
    }
    let path = window_path(xwin);
    let bus_name = ATSPI.with(|cell| cell.borrow().bus.as_ref().map(|b| b.name.clone()).unwrap_or_default());
    emit_event(ROOT_PATH, EVENT_OBJECT, "ChildrenChanged", "remove", 0, 0, "(so)", |v| {
        write_ref(v, &bus_name, &path);
    });
}

pub(super) fn window_focused(xwin: u64, active: bool) {
    let connected = ATSPI.with(|cell| cell.borrow().bus.is_some());
    if !connected {
        return;
    }
    let path = window_path(xwin);
    let member = if active { "Activate" } else { "Deactivate" };
    emit_event(&path, EVENT_WINDOW, member, "", 0, 0, "s", |v| v.str(""));
}

pub(crate) fn tell_focus() {
    let connected = ATSPI.with(|cell| cell.borrow().bus.is_some());
    if !connected {
        return;
    }
    let xwin = super::handle() as u64;
    if xwin == 0 {
        return;
    }
    if KEPT.with(|k| k.borrow().as_ref().is_some_and(|k| k.made.elapsed() >= KEEP)) {
        KEPT.set(None);
    }
    let now = crate::element::focus_key();
    if FOCUS_KEY.with(|f| *f.borrow() == now) {
        return;
    }
    FOCUS_KEY.set(now.clone());
    let prev_id = FOCUS_ID.get();
    let next_id = now
        .as_deref()
        .and_then(|key| {
            let tree = tree()?;
            tree.nodes.iter().find(|n| n.focus_key().as_deref() == Some(key)).map(|n| n.id)
        })
        .unwrap_or(0);
    FOCUS_ID.set(next_id);
    if prev_id != 0 && prev_id != next_id {
        emit_event(&node_path(xwin, prev_id), EVENT_OBJECT, "StateChanged", "focused", 0, 0, "i", |v| v.i32(0));
    }
    if next_id != 0 {
        emit_event(&node_path(xwin, next_id), EVENT_OBJECT, "StateChanged", "focused", 1, 0, "i", |v| v.i32(0));
    }
}

pub fn announce(text: &str, polite: bool) {
    let text = text.trim();
    if text.is_empty() || !ensure_connected() {
        return;
    }
    let xwin = super::handle() as u64;
    let path = if xwin != 0 { window_path(xwin) } else { ROOT_PATH.to_string() };
    let priority = if polite { LIVE_POLITE } else { LIVE_ASSERTIVE };
    emit_event(&path, EVENT_OBJECT, "Announcement", "", priority, 0, "s", |v| v.str(text));
}

pub(super) fn dispatch() {
    let incoming: Vec<Msg> = ATSPI.with(|cell| {
        let state = cell.borrow();
        let Some(bus) = &state.bus else { return Vec::new() };
        bus.conn.read_write(0);
        let mut msgs = Vec::new();
        while let Some(msg) = bus.conn.pop_message() {
            if msg.kind() == MSG_METHOD_CALL {
                msgs.push(msg);
            }
        }
        msgs
    });
    if incoming.is_empty() {
        return;
    }
    let Some((bus_name, desktop)) = ATSPI.with(|cell| {
        cell.borrow().bus.as_ref().map(|b| (b.name.clone(), b.desktop.clone()))
    }) else {
        return;
    };
    for msg in incoming {
        let reply = handle_call(&bus_name, &desktop, &msg);
        if let Some(reply) = reply {
            ATSPI.with(|cell| {
                if let Some(bus) = &cell.borrow().bus {
                    bus.conn.send(&reply);
                    bus.conn.flush();
                }
            });
        }
    }
}

fn atspi_role(role: Role, masked: bool) -> (u32, &'static str) {
    use Role::*;
    match role {
        Text => (ROLE_STATIC, "static"),
        Heading => (ROLE_HEADING, "heading"),
        Image => (ROLE_IMAGE, "image"),
        Button => (ROLE_PUSH_BUTTON, "button"),
        Link => (ROLE_LINK, "link"),
        CheckBox => (ROLE_CHECK_BOX, "check box"),
        Switch => (ROLE_SWITCH, "switch"),
        Radio => (ROLE_RADIO_BUTTON, "radio button"),
        Tab => (ROLE_PAGE_TAB, "page tab"),
        TabList => (ROLE_PAGE_TAB_LIST, "page tab list"),
        Menu => (ROLE_MENU, "menu"),
        MenuItem => (ROLE_MENU_ITEM, "menu item"),
        List => (ROLE_LIST, "list"),
        ListItem => (ROLE_LIST_ITEM, "list item"),
        ComboBox => (ROLE_COMBO_BOX, "combo box"),
        Edit if masked => (ROLE_PASSWORD_TEXT, "password text"),
        Edit => (ROLE_TEXT, "text"),
        Slider => (ROLE_SLIDER, "slider"),
        Progress => (ROLE_PROGRESS_BAR, "progress bar"),
        Status => (ROLE_STATUS_BAR, "status bar"),
        Dialog => (ROLE_DIALOG, "dialog"),
        Group | Hidden => (ROLE_GROUPING, "grouping"),
    }
}

fn state_bits(states: &[u32]) -> [u32; 2] {
    let mut bits = [0u32; 2];
    for &s in states {
        if s < 32 {
            bits[0] |= 1u32 << s;
        } else if s < 64 {
            bits[1] |= 1u32 << (s - 32);
        }
    }
    bits
}

fn node_states(node: &Node, focused_key: Option<&str>) -> [u32; 2] {
    let mut s = Vec::with_capacity(12);
    if !node.is_disabled() {
        s.push(STATE_ENABLED);
        s.push(STATE_SENSITIVE);
    }
    if node.rect.w > 0 && node.rect.h > 0 {
        s.push(STATE_VISIBLE);
        s.push(STATE_SHOWING);
    }
    if let Some(key) = node.focus_key() {
        s.push(STATE_FOCUSABLE);
        if focused_key == Some(&*key) {
            s.push(STATE_FOCUSED);
        }
    }
    if node.role == Role::Edit {
        s.push(STATE_EDITABLE);
    }
    if let Some(checked) = node.checked() {
        if matches!(node.role, Role::Tab | Role::ListItem | Role::Radio) {
            s.push(STATE_SELECTABLE);
            if checked {
                s.push(STATE_SELECTED);
            }
        } else if checked {
            s.push(STATE_CHECKED);
        }
    }
    if let Some(expanded) = node.expanded() {
        s.push(STATE_EXPANDABLE);
        if expanded {
            s.push(STATE_EXPANDED);
        }
    }
    state_bits(&s)
}

fn node_interfaces(node: &Node) -> Vec<&'static str> {
    let mut ifaces = vec![IFACE_ACCESSIBLE, IFACE_COMPONENT];
    if node.pressable() {
        ifaces.push(IFACE_ACTION);
    }
    if node.range().is_some() {
        ifaces.push(IFACE_VALUE);
    }
    if node.role == Role::Edit {
        ifaces.push(IFACE_TEXT);
        ifaces.push(IFACE_EDITABLE_TEXT);
    }
    ifaces
}

fn app_name() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "vitreo".to_string())
}

fn ok_reply(call: &Msg, write: impl FnOnce(&mut Writer)) -> Option<Msg> {
    let mut reply = call.method_return()?;
    write(&mut reply.write());
    Some(reply)
}

fn err_reply(call: &Msg, name: &str, text: &str) -> Option<Msg> {
    call.error(name, text)
}

fn handle_call(bus_name: &str, desktop: &(String, String), msg: &Msg) -> Option<Msg> {
    let path = msg.path().unwrap_or_default();
    let iface = msg.interface().unwrap_or_default();
    let member = msg.member().unwrap_or_default();
    if iface == IFACE_INTROSPECTABLE && member == "Introspect" {
        return ok_reply(msg, |w| w.str(INTROSPECT_XML));
    }
    let Some(target) = parse_path(&path) else {
        return err_reply(msg, "org.freedesktop.DBus.Error.UnknownObject", "unknown accessible object");
    };
    if iface == IFACE_PROPERTIES {
        return handle_properties(bus_name, desktop, target, &member, msg);
    }
    match target {
        PathTarget::Root => handle_root(bus_name, desktop, &iface, &member, msg),
        PathTarget::Window(xwin) => handle_window(bus_name, xwin, &iface, &member, msg),
        PathTarget::Node(xwin, node_id) => handle_node(bus_name, xwin, node_id, &iface, &member, msg),
    }
}

fn handle_properties(bus_name: &str, desktop: &(String, String), target: PathTarget, member: &str, msg: &Msg) -> Option<Msg> {
    let mut r = msg.read()?;
    let prop_iface = r.string().unwrap_or_default();
    match member {
        "Get" => {
            if !r.next() {
                return err_reply(msg, "org.freedesktop.DBus.Error.InvalidArgs", "missing property name");
            }
            let prop = r.string().unwrap_or_default();
            get_property(bus_name, desktop, target, &prop_iface, &prop, msg)
        }
        "Set" => {
            if !r.next() {
                return err_reply(msg, "org.freedesktop.DBus.Error.InvalidArgs", "missing property name");
            }
            let prop = r.string().unwrap_or_default();
            if !r.next() || r.arg_type() != TYPE_VARIANT {
                return err_reply(msg, "org.freedesktop.DBus.Error.InvalidArgs", "missing property value");
            }
            let mut val = r.recurse();
            if prop_iface == IFACE_VALUE && prop == "CurrentValue" {
                if let (PathTarget::Node(xwin, node_id), Some(v)) = (target, val.f64()) {
                    in_window(xwin as isize, || {
                        if let Some(tree) = tree() {
                            if let Some(node) = tree.nodes.iter().find(|n| n.id == node_id) {
                                node.slide_to(v.round() as i32);
                                crate::engine::update_frame();
                            }
                        }
                    });
                    return ok_reply(msg, |_| {});
                }
            }
            err_reply(msg, "org.freedesktop.DBus.Error.PropertyReadOnly", "property is read-only")
        }
        "GetAll" => ok_reply(msg, |w| {
            w.container(TYPE_ARRAY, Some("{sv}"), |dict| {
                write_all_properties(bus_name, desktop, target, &prop_iface, dict);
            });
        }),
        _ => err_reply(msg, "org.freedesktop.DBus.Error.UnknownMethod", "unknown Properties method"),
    }
}

fn get_property(bus_name: &str, desktop: &(String, String), target: PathTarget, iface: &str, prop: &str, msg: &Msg) -> Option<Msg> {
    match (target, iface, prop) {
        (PathTarget::Root, IFACE_APPLICATION, "ToolkitName") => {
            ok_reply(msg, |w| w.container(TYPE_VARIANT, Some("s"), |v| v.str("vitreo")))
        }
        (PathTarget::Root, IFACE_APPLICATION, "Version") => {
            ok_reply(msg, |w| w.container(TYPE_VARIANT, Some("s"), |v| v.str(env!("CARGO_PKG_VERSION"))))
        }
        (PathTarget::Root, IFACE_APPLICATION, "Id") => {
            ok_reply(msg, |w| w.container(TYPE_VARIANT, Some("i"), |v| v.i32(0)))
        }
        (PathTarget::Root, IFACE_ACCESSIBLE, "Name") => {
            let name = app_name();
            ok_reply(msg, |w| w.container(TYPE_VARIANT, Some("s"), |v| v.str(&name)))
        }
        (PathTarget::Root, IFACE_ACCESSIBLE, "Description") => {
            ok_reply(msg, |w| w.container(TYPE_VARIANT, Some("s"), |v| v.str("")))
        }
        (PathTarget::Root, IFACE_ACCESSIBLE, "Parent") => {
            ok_reply(msg, |w| w.container(TYPE_VARIANT, Some("(so)"), |v| write_ref(v, &desktop.0, &desktop.1)))
        }
        (PathTarget::Root, IFACE_ACCESSIBLE, "ChildCount") => {
            let n = all_window_ids().len() as i32;
            ok_reply(msg, |w| w.container(TYPE_VARIANT, Some("i"), |v| v.i32(n)))
        }
        (PathTarget::Window(xwin), IFACE_ACCESSIBLE, "Name") => {
            let title = window_title_of(xwin).unwrap_or_default();
            ok_reply(msg, |w| w.container(TYPE_VARIANT, Some("s"), |v| v.str(&title)))
        }
        (PathTarget::Window(_), IFACE_ACCESSIBLE, "Description") => {
            ok_reply(msg, |w| w.container(TYPE_VARIANT, Some("s"), |v| v.str("")))
        }
        (PathTarget::Window(_), IFACE_ACCESSIBLE, "Parent") => {
            ok_reply(msg, |w| w.container(TYPE_VARIANT, Some("(so)"), |v| write_ref(v, bus_name, ROOT_PATH)))
        }
        (PathTarget::Window(xwin), IFACE_ACCESSIBLE, "ChildCount") => {
            let n = in_window(xwin as isize, || tree().map_or(0, |t| t.top.len() as i32)).unwrap_or(0);
            ok_reply(msg, |w| w.container(TYPE_VARIANT, Some("i"), |v| v.i32(n)))
        }
        (PathTarget::Node(xwin, node_id), IFACE_ACCESSIBLE, prop) => {
            in_window(xwin as isize, || {
                let tree = tree()?;
                let node = tree.nodes.iter().find(|n| n.id == node_id)?;
                match prop {
                    "Name" => ok_reply(msg, |w| w.container(TYPE_VARIANT, Some("s"), |v| v.str(&node.name()))),
                    "Description" => ok_reply(msg, |w| w.container(TYPE_VARIANT, Some("s"), |v| v.str(&node.help()))),
                    "Parent" => {
                        let parent_path = match node.parent {
                            Some(p) => node_path(xwin, tree.nodes[p].id),
                            None => window_path(xwin),
                        };
                        ok_reply(msg, |w| w.container(TYPE_VARIANT, Some("(so)"), |v| write_ref(v, bus_name, &parent_path)))
                    }
                    "ChildCount" => {
                        let n = node.children.len() as i32;
                        ok_reply(msg, |w| w.container(TYPE_VARIANT, Some("i"), |v| v.i32(n)))
                    }
                    _ => None,
                }
            })
            .flatten()
            .or_else(|| err_reply(msg, "org.freedesktop.DBus.Error.UnknownProperty", "unknown Accessible property"))
        }
        (PathTarget::Node(xwin, node_id), IFACE_ACTION, "NActions") => {
            let n = in_window(xwin as isize, || {
                tree()?.nodes.iter().find(|n| n.id == node_id).map(|n| i32::from(n.pressable()))
            })
            .flatten()
            .unwrap_or(0);
            ok_reply(msg, |w| w.container(TYPE_VARIANT, Some("i"), |v| v.i32(n)))
        }
        (PathTarget::Node(xwin, node_id), IFACE_VALUE, prop) => {
            let range = in_window(xwin as isize, || tree()?.nodes.iter().find(|n| n.id == node_id)?.range()).flatten();
            let Some((val, min, max)) = range else {
                return err_reply(msg, "org.freedesktop.DBus.Error.UnknownProperty", "not a range control");
            };
            let number = match prop {
                "CurrentValue" => f64::from(val),
                "MinimumValue" => f64::from(min),
                "MaximumValue" => f64::from(max),
                "MinimumIncrement" => 1.0,
                _ => return err_reply(msg, "org.freedesktop.DBus.Error.UnknownProperty", "unknown Value property"),
            };
            ok_reply(msg, |w| w.container(TYPE_VARIANT, Some("d"), |v| v.f64(number)))
        }
        (PathTarget::Node(xwin, node_id), IFACE_TEXT, "CharacterCount") => {
            let n = in_window(xwin as isize, || {
                tree()?.nodes.iter().find(|n| n.id == node_id)?.value().map(|s| s.chars().count() as i32)
            })
            .flatten()
            .unwrap_or(0);
            ok_reply(msg, |w| w.container(TYPE_VARIANT, Some("i"), |v| v.i32(n)))
        }
        (PathTarget::Node(_, _), IFACE_TEXT, "CaretOffset") => {
            ok_reply(msg, |w| w.container(TYPE_VARIANT, Some("i"), |v| v.i32(0)))
        }
        _ => err_reply(msg, "org.freedesktop.DBus.Error.UnknownProperty", "unknown property"),
    }
}

fn write_all_properties(bus_name: &str, desktop: &(String, String), target: PathTarget, iface: &str, dict: &mut Writer) {
    match (target, iface) {
        (PathTarget::Root, IFACE_APPLICATION) => {
            dict.dict_variant("ToolkitName", "s", |v| v.str("vitreo"));
            dict.dict_variant("Version", "s", |v| v.str(env!("CARGO_PKG_VERSION")));
            dict.dict_variant("Id", "i", |v| v.i32(0));
        }
        (PathTarget::Root, IFACE_ACCESSIBLE) => {
            let name = app_name();
            dict.dict_variant("Name", "s", |v| v.str(&name));
            dict.dict_variant("Description", "s", |v| v.str(""));
            dict.dict_variant("Parent", "(so)", |v| write_ref(v, &desktop.0, &desktop.1));
            dict.dict_variant("ChildCount", "i", |v| v.i32(all_window_ids().len() as i32));
        }
        (PathTarget::Window(xwin), IFACE_ACCESSIBLE) => {
            let title = window_title_of(xwin).unwrap_or_default();
            let count = in_window(xwin as isize, || tree().map_or(0, |t| t.top.len() as i32)).unwrap_or(0);
            dict.dict_variant("Name", "s", |v| v.str(&title));
            dict.dict_variant("Description", "s", |v| v.str(""));
            dict.dict_variant("Parent", "(so)", |v| write_ref(v, bus_name, ROOT_PATH));
            dict.dict_variant("ChildCount", "i", |v| v.i32(count));
        }
        (PathTarget::Node(xwin, node_id), IFACE_ACCESSIBLE) => {
            in_window(xwin as isize, || {
                let Some(tree) = tree() else { return };
                let Some(node) = tree.nodes.iter().find(|n| n.id == node_id) else { return };
                let parent_path = match node.parent {
                    Some(p) => node_path(xwin, tree.nodes[p].id),
                    None => window_path(xwin),
                };
                dict.dict_variant("Name", "s", |v| v.str(&node.name()));
                dict.dict_variant("Description", "s", |v| v.str(&node.help()));
                dict.dict_variant("Parent", "(so)", |v| write_ref(v, bus_name, &parent_path));
                dict.dict_variant("ChildCount", "i", |v| v.i32(node.children.len() as i32));
            });
        }
        _ => {}
    }
}

fn handle_root(bus_name: &str, _desktop: &(String, String), iface: &str, member: &str, msg: &Msg) -> Option<Msg> {
    if iface != IFACE_ACCESSIBLE {
        return err_reply(msg, "org.freedesktop.DBus.Error.UnknownMethod", "unknown method on root");
    }
    let wins = all_window_ids();
    match member {
        "GetRole" => ok_reply(msg, |w| w.u32(ROLE_APPLICATION)),
        "GetRoleName" | "GetLocalizedRoleName" => ok_reply(msg, |w| w.str("application")),
        "GetState" => ok_reply(msg, |w| w.u32_array(&state_bits(&[]))),
        "GetIndexInParent" => ok_reply(msg, |w| w.i32(-1)),
        "GetChildAtIndex" => {
            let idx = msg.read().and_then(|mut r| r.i32()).unwrap_or(-1);
            let path = usize::try_from(idx).ok().and_then(|i| wins.get(i)).map(|&w| window_path(w));
            ok_reply(msg, |w| match &path {
                Some(p) => write_ref(w, bus_name, p),
                None => write_ref(w, "", NULL_PATH),
            })
        }
        "GetChildren" => ok_reply(msg, |w| {
            w.container(TYPE_ARRAY, Some("(so)"), |arr| {
                for id in &wins {
                    write_ref(arr, bus_name, &window_path(*id));
                }
            });
        }),
        "GetInterfaces" => ok_reply(msg, |w| {
            w.container(TYPE_ARRAY, Some("s"), |arr| {
                arr.str(IFACE_ACCESSIBLE);
                arr.str(IFACE_APPLICATION);
            });
        }),
        "GetAttributes" => ok_reply(msg, |w| w.container(TYPE_ARRAY, Some("{ss}"), |_| {})),
        "GetApplication" => ok_reply(msg, |w| write_ref(w, bus_name, ROOT_PATH)),
        _ => err_reply(msg, "org.freedesktop.DBus.Error.UnknownMethod", "unknown Accessible method"),
    }
}

fn handle_window(bus_name: &str, xwin: u64, iface: &str, member: &str, msg: &Msg) -> Option<Msg> {
    in_window(xwin as isize, || match (iface, member) {
        (IFACE_ACCESSIBLE, "GetRole") => ok_reply(msg, |w| w.u32(ROLE_FRAME)),
        (IFACE_ACCESSIBLE, "GetRoleName" | "GetLocalizedRoleName") => ok_reply(msg, |w| w.str("frame")),
        (IFACE_ACCESSIBLE, "GetState") => {
            let mut s = vec![STATE_ENABLED, STATE_SENSITIVE, STATE_VISIBLE, STATE_SHOWING];
            if super::window_focused() {
                s.push(STATE_ACTIVE);
            }
            ok_reply(msg, |w| w.u32_array(&state_bits(&s)))
        }
        (IFACE_ACCESSIBLE, "GetIndexInParent") => {
            let idx = all_window_ids().iter().position(|&id| id == xwin).map_or(-1, |i| i as i32);
            ok_reply(msg, |w| w.i32(idx))
        }
        (IFACE_ACCESSIBLE, "GetChildAtIndex") => {
            let idx = msg.read().and_then(|mut r| r.i32()).unwrap_or(-1);
            let child = tree().and_then(|t| {
                let &at = t.top.get(usize::try_from(idx).ok()?)?;
                Some(node_path(xwin, t.nodes[at].id))
            });
            ok_reply(msg, |w| match &child {
                Some(p) => write_ref(w, bus_name, p),
                None => write_ref(w, "", NULL_PATH),
            })
        }
        (IFACE_ACCESSIBLE, "GetChildren") => {
            let ids: Vec<usize> = tree().map_or_default(|t| t.top.iter().map(|&i| t.nodes[i].id).collect());
            ok_reply(msg, |w| {
                w.container(TYPE_ARRAY, Some("(so)"), |arr| {
                    for id in ids {
                        write_ref(arr, bus_name, &node_path(xwin, id));
                    }
                });
            })
        }
        (IFACE_ACCESSIBLE, "GetInterfaces") => ok_reply(msg, |w| {
            w.container(TYPE_ARRAY, Some("s"), |arr| {
                arr.str(IFACE_ACCESSIBLE);
                arr.str(IFACE_COMPONENT);
            });
        }),
        (IFACE_ACCESSIBLE, "GetAttributes") => ok_reply(msg, |w| w.container(TYPE_ARRAY, Some("{ss}"), |_| {})),
        (IFACE_ACCESSIBLE, "GetApplication") => ok_reply(msg, |w| write_ref(w, bus_name, ROOT_PATH)),
        (IFACE_COMPONENT, "GetExtents") => {
            let coord = msg.read().and_then(|mut r| r.u32()).unwrap_or(COORD_SCREEN);
            let (ox, oy) = if coord == COORD_SCREEN { window_screen_origin(xwin) } else { (0, 0) };
            let (w_px, h_px) = super::native_size();
            ok_reply(msg, |w| {
                w.container(TYPE_STRUCT, None, |r| {
                    r.i32(ox);
                    r.i32(oy);
                    r.i32(w_px);
                    r.i32(h_px);
                });
            })
        }
        (IFACE_COMPONENT, "GetPosition") => {
            let coord = msg.read().and_then(|mut r| r.u32()).unwrap_or(COORD_SCREEN);
            let (ox, oy) = if coord == COORD_SCREEN { window_screen_origin(xwin) } else { (0, 0) };
            ok_reply(msg, |w| {
                w.i32(ox);
                w.i32(oy);
            })
        }
        (IFACE_COMPONENT, "GetSize") => {
            let (w_px, h_px) = super::native_size();
            ok_reply(msg, |w| {
                w.i32(w_px);
                w.i32(h_px);
            })
        }
        (IFACE_COMPONENT, "GetAccessibleAtPoint") => {
            let mut r = msg.read()?;
            let x = r.i32()?;
            if !r.next() { return None; }
            let y = r.i32()?;
            let coord = if r.next() { r.u32().unwrap_or(COORD_SCREEN) } else { COORD_SCREEN };
            let (ox, oy) = if coord == COORD_SCREEN { window_screen_origin(xwin) } else { (0, 0) };
            let (lx, ly) = super::layout_point(x - ox, y - oy);
            let found = tree().and_then(|t| {
                t.nodes.iter().rev().find(|n| n.rect.contains(lx, ly)).map(|n| node_path(xwin, n.id))
            });
            ok_reply(msg, |w| match &found {
                Some(p) => write_ref(w, bus_name, p),
                None => write_ref(w, "", NULL_PATH),
            })
        }
        (IFACE_COMPONENT, "GrabFocus") => {
            super::bring_to_front();
            ok_reply(msg, |w| w.bool(true))
        }
        _ => err_reply(msg, "org.freedesktop.DBus.Error.UnknownMethod", "unknown window method"),
    })
    .flatten()
    .or_else(|| err_reply(msg, "org.freedesktop.DBus.Error.UnknownObject", "window not found"))
}

fn node_extents(xwin: u64, rect: crate::Rect, coord: u32) -> (i32, i32, i32, i32) {
    let (ox, oy) = if coord == COORD_SCREEN { window_screen_origin(xwin) } else { (0, 0) };
    let on = crate::render::record::on_screen(rect);
    (ox + on.x, oy + on.y, on.w, on.h)
}

fn handle_node(bus_name: &str, xwin: u64, node_id: usize, iface: &str, member: &str, msg: &Msg) -> Option<Msg> {
    in_window(xwin as isize, || {
        let tree = tree()?;
        let at = tree.nodes.iter().position(|n| n.id == node_id)?;
        let node = &tree.nodes[at];
        match (iface, member) {
            (IFACE_ACCESSIBLE, "GetRole") => ok_reply(msg, |w| w.u32(atspi_role(node.role, node.is_masked()).0)),
            (IFACE_ACCESSIBLE, "GetRoleName" | "GetLocalizedRoleName") => {
                ok_reply(msg, |w| w.str(atspi_role(node.role, node.is_masked()).1))
            }
            (IFACE_ACCESSIBLE, "GetState") => {
                let focused = crate::element::focus_key();
                ok_reply(msg, |w| w.u32_array(&node_states(node, focused.as_deref())))
            }
            (IFACE_ACCESSIBLE, "GetIndexInParent") => {
                let siblings = match node.parent {
                    Some(p) => &tree.nodes[p].children,
                    None => &tree.top,
                };
                let idx = siblings.iter().position(|&c| c == at).map_or(-1, |i| i as i32);
                ok_reply(msg, |w| w.i32(idx))
            }
            (IFACE_ACCESSIBLE, "GetChildAtIndex") => {
                let idx = msg.read().and_then(|mut r| r.i32()).unwrap_or(-1);
                let child = usize::try_from(idx)
                    .ok()
                    .and_then(|i| node.children.get(i))
                    .map(|&c| node_path(xwin, tree.nodes[c].id));
                ok_reply(msg, |w| match &child {
                    Some(p) => write_ref(w, bus_name, p),
                    None => write_ref(w, "", NULL_PATH),
                })
            }
            (IFACE_ACCESSIBLE, "GetChildren") => ok_reply(msg, |w| {
                w.container(TYPE_ARRAY, Some("(so)"), |arr| {
                    for &c in &node.children {
                        write_ref(arr, bus_name, &node_path(xwin, tree.nodes[c].id));
                    }
                });
            }),
            (IFACE_ACCESSIBLE, "GetInterfaces") => ok_reply(msg, |w| {
                let ifaces = node_interfaces(node);
                w.container(TYPE_ARRAY, Some("s"), |arr| {
                    for name in ifaces {
                        arr.str(name);
                    }
                });
            }),
            (IFACE_ACCESSIBLE, "GetAttributes") => ok_reply(msg, |w| w.container(TYPE_ARRAY, Some("{ss}"), |_| {})),
            (IFACE_ACCESSIBLE, "GetApplication") => ok_reply(msg, |w| write_ref(w, bus_name, ROOT_PATH)),
            (IFACE_COMPONENT, "GetExtents") => {
                let coord = msg.read().and_then(|mut r| r.u32()).unwrap_or(COORD_SCREEN);
                let (x, y, ww, hh) = node_extents(xwin, node.rect, coord);
                ok_reply(msg, |w| {
                    w.container(TYPE_STRUCT, None, |r| {
                        r.i32(x);
                        r.i32(y);
                        r.i32(ww);
                        r.i32(hh);
                    });
                })
            }
            (IFACE_COMPONENT, "GetPosition") => {
                let coord = msg.read().and_then(|mut r| r.u32()).unwrap_or(COORD_SCREEN);
                let (x, y, _, _) = node_extents(xwin, node.rect, coord);
                ok_reply(msg, |w| {
                    w.i32(x);
                    w.i32(y);
                })
            }
            (IFACE_COMPONENT, "GetSize") => {
                let (_, _, ww, hh) = node_extents(xwin, node.rect, 1);
                ok_reply(msg, |w| {
                    w.i32(ww);
                    w.i32(hh);
                })
            }
            (IFACE_COMPONENT, "Contains") => {
                let mut r = msg.read()?;
                let x = r.i32()?;
                if !r.next() { return None; }
                let y = r.i32()?;
                let coord = if r.next() { r.u32().unwrap_or(COORD_SCREEN) } else { COORD_SCREEN };
                let (ex, ey, ew, eh) = node_extents(xwin, node.rect, coord);
                let inside = x >= ex && y >= ey && x < ex + ew && y < ey + eh;
                ok_reply(msg, |w| w.bool(inside))
            }
            (IFACE_COMPONENT, "GetAccessibleAtPoint") => {
                let mut r = msg.read()?;
                let x = r.i32()?;
                if !r.next() { return None; }
                let y = r.i32()?;
                let coord = if r.next() { r.u32().unwrap_or(COORD_SCREEN) } else { COORD_SCREEN };
                let (ox, oy) = if coord == COORD_SCREEN { window_screen_origin(xwin) } else { (0, 0) };
                let (lx, ly) = super::layout_point(x - ox, y - oy);
                let found = node
                    .children
                    .iter()
                    .rev()
                    .find(|&&c| tree.nodes[c].rect.contains(lx, ly))
                    .map(|&c| node_path(xwin, tree.nodes[c].id));
                ok_reply(msg, |w| match &found {
                    Some(p) => write_ref(w, bus_name, p),
                    None => write_ref(w, "", NULL_PATH),
                })
            }
            (IFACE_COMPONENT, "GrabFocus") => {
                let ok = if let Some(key) = node.focus_key() {
                    crate::element::focus(&key);
                    crate::engine::update_frame();
                    true
                } else {
                    false
                };
                ok_reply(msg, |w| w.bool(ok))
            }
            (IFACE_ACTION, "GetName") => ok_reply(msg, |w| w.str(if node.pressable() { "press" } else { "" })),
            (IFACE_ACTION, "GetDescription" | "GetKeyBinding") => ok_reply(msg, |w| w.str("")),
            (IFACE_ACTION, "DoAction") => {
                let ok = if node.pressable() {
                    node.press();
                    crate::engine::update_frame();
                    true
                } else {
                    false
                };
                ok_reply(msg, |w| w.bool(ok))
            }
            (IFACE_TEXT, "GetText") => {
                let mut r = msg.read();
                let start = r.as_mut().and_then(Reader::i32).unwrap_or(0).max(0) as usize;
                let end = r
                    .as_mut()
                    .and_then(|r| r.next().then(|| r.i32()).flatten())
                    .unwrap_or(-1);
                let text = node.value().unwrap_or_default();
                let chars: Vec<char> = text.chars().collect();
                let to = if end < 0 { chars.len() } else { (end as usize).min(chars.len()) };
                let slice: String = if start < to { chars[start..to].iter().collect() } else { String::new() };
                ok_reply(msg, |w| w.str(&slice))
            }
            (IFACE_EDITABLE_TEXT, "SetTextContents") => {
                let text = msg.read().and_then(|mut r| r.string()).unwrap_or_default();
                node.set_value(&text);
                crate::engine::update_frame();
                ok_reply(msg, |w| w.bool(true))
            }
            _ => err_reply(msg, "org.freedesktop.DBus.Error.UnknownMethod", "unknown node method"),
        }
    })
    .flatten()
    .or_else(|| err_reply(msg, "org.freedesktop.DBus.Error.UnknownObject", "node not found"))
}

const INTROSPECT_XML: &str = r#"<!DOCTYPE node PUBLIC "-//freedesktop//DTD D-BUS Object Introspection 1.0//EN"
"http://www.freedesktop.org/standards/dbus/1.0/introspect.dtd">
<node>
  <interface name="org.freedesktop.DBus.Properties">
    <method name="Get"><arg direction="in" type="s"/><arg direction="in" type="s"/><arg direction="out" type="v"/></method>
    <method name="Set"><arg direction="in" type="s"/><arg direction="in" type="s"/><arg direction="in" type="v"/></method>
    <method name="GetAll"><arg direction="in" type="s"/><arg direction="out" type="a{sv}"/></method>
  </interface>
  <interface name="org.freedesktop.DBus.Introspectable">
    <method name="Introspect"><arg direction="out" type="s"/></method>
  </interface>
  <interface name="org.a11y.atspi.Accessible">
    <property name="Name" type="s" access="read"/>
    <property name="Description" type="s" access="read"/>
    <property name="Parent" type="(so)" access="read"/>
    <property name="ChildCount" type="i" access="read"/>
    <method name="GetChildAtIndex"><arg direction="in" type="i"/><arg direction="out" type="(so)"/></method>
    <method name="GetChildren"><arg direction="out" type="a(so)"/></method>
    <method name="GetIndexInParent"><arg direction="out" type="i"/></method>
    <method name="GetRole"><arg direction="out" type="u"/></method>
    <method name="GetRoleName"><arg direction="out" type="s"/></method>
    <method name="GetLocalizedRoleName"><arg direction="out" type="s"/></method>
    <method name="GetState"><arg direction="out" type="au"/></method>
    <method name="GetAttributes"><arg direction="out" type="a{ss}"/></method>
    <method name="GetInterfaces"><arg direction="out" type="as"/></method>
    <method name="GetApplication"><arg direction="out" type="(so)"/></method>
  </interface>
  <interface name="org.a11y.atspi.Component">
    <method name="Contains"><arg direction="in" type="i"/><arg direction="in" type="i"/><arg direction="in" type="u"/><arg direction="out" type="b"/></method>
    <method name="GetAccessibleAtPoint"><arg direction="in" type="i"/><arg direction="in" type="i"/><arg direction="in" type="u"/><arg direction="out" type="(so)"/></method>
    <method name="GetExtents"><arg direction="in" type="u"/><arg direction="out" type="(iiii)"/></method>
    <method name="GetPosition"><arg direction="in" type="u"/><arg direction="out" type="i"/><arg direction="out" type="i"/></method>
    <method name="GetSize"><arg direction="out" type="i"/><arg direction="out" type="i"/></method>
    <method name="GrabFocus"><arg direction="out" type="b"/></method>
  </interface>
  <interface name="org.a11y.atspi.Action">
    <property name="NActions" type="i" access="read"/>
    <method name="GetName"><arg direction="in" type="i"/><arg direction="out" type="s"/></method>
    <method name="GetDescription"><arg direction="in" type="i"/><arg direction="out" type="s"/></method>
    <method name="GetKeyBinding"><arg direction="in" type="i"/><arg direction="out" type="s"/></method>
    <method name="DoAction"><arg direction="in" type="i"/><arg direction="out" type="b"/></method>
  </interface>
  <interface name="org.a11y.atspi.Value">
    <property name="MinimumValue" type="d" access="read"/>
    <property name="MaximumValue" type="d" access="read"/>
    <property name="MinimumIncrement" type="d" access="read"/>
    <property name="CurrentValue" type="d" access="readwrite"/>
  </interface>
  <interface name="org.a11y.atspi.Text">
    <property name="CharacterCount" type="i" access="read"/>
    <property name="CaretOffset" type="i" access="read"/>
    <method name="GetText"><arg direction="in" type="i"/><arg direction="in" type="i"/><arg direction="out" type="s"/></method>
  </interface>
  <interface name="org.a11y.atspi.EditableText">
    <method name="SetTextContents"><arg direction="in" type="s"/><arg direction="out" type="b"/></method>
  </interface>
</node>"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accessible_paths_round_trip_root_windows_and_nodes() {
        assert_eq!(parse_path(ROOT_PATH), Some(PathTarget::Root));
        assert_eq!(parse_path(&window_path(12345)), Some(PathTarget::Window(12345)));
        assert_eq!(parse_path(&node_path(12345, 99)), Some(PathTarget::Node(12345, 99)));
        assert_eq!(parse_path("/org/a11y/atspi/null"), None);
        assert_eq!(parse_path("/org/a11y/atspi/accessible/wabc"), None);
    }

    #[test]
    fn roles_and_states_map_to_atspi_constants() {
        assert_eq!(atspi_role(Role::Button, false), (ROLE_PUSH_BUTTON, "button"));
        assert_eq!(atspi_role(Role::Edit, false), (ROLE_TEXT, "text"));
        assert_eq!(atspi_role(Role::Edit, true), (ROLE_PASSWORD_TEXT, "password text"));
        assert_eq!(atspi_role(Role::Switch, false), (ROLE_SWITCH, "switch"));
        let bits = state_bits(&[STATE_ENABLED, STATE_FOCUSABLE, STATE_FOCUSED, STATE_CHECKED]);
        assert_eq!(bits[0], (1 << STATE_ENABLED) | (1 << STATE_FOCUSABLE) | (1 << STATE_FOCUSED) | (1 << STATE_CHECKED));
        assert_eq!(bits[1], 0);
    }
}
