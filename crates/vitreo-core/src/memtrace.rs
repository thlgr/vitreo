use std::alloc::{GlobalAlloc, Layout, System};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

pub struct Counting;

static CURRENT: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
const SLOTS: usize = 1024;
const LARGE: usize = 128 * 1024;
static LIVE: Mutex<[(usize, usize, u32); SLOTS]> = Mutex::new([(0, 0, 0); SLOTS]);
thread_local! { static TAG: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }; }
static TAGS: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
static ENABLED: AtomicBool = AtomicBool::new(false);

// Every block of ordinary alignment carries the tag it was allocated under in a header, so
// live bytes can be told apart by who asked for them, however small the blocks are.
const HEADER: usize = 16;
const TAG_SLOTS: usize = 64;
static TAG_BYTES: [AtomicUsize; TAG_SLOTS] = [const { AtomicUsize::new(0) }; TAG_SLOTS];
static TAG_BLOCKS: [AtomicUsize; TAG_SLOTS] = [const { AtomicUsize::new(0) }; TAG_SLOTS];
// Every request since the last report, by who was asking: what a stretch of work churns
// through, which the live totals do not show.
static TAG_CALLS: [AtomicUsize; TAG_SLOTS] = [const { AtomicUsize::new(0) }; TAG_SLOTS];
static TAG_ASKED: [AtomicUsize; TAG_SLOTS] = [const { AtomicUsize::new(0) }; TAG_SLOTS];

fn called(size: usize) {
    let tag = (current_tag() as usize).min(TAG_SLOTS - 1);
    TAG_CALLS[tag].fetch_add(1, Ordering::Relaxed);
    TAG_ASKED[tag].fetch_add(size, Ordering::Relaxed);
}
// Live blocks by size: 16-byte steps up to 512, then powers of two.
const SIZE_SLOTS: usize = 48;
static SIZE_BYTES: [AtomicUsize; SIZE_SLOTS] = [const { AtomicUsize::new(0) }; SIZE_SLOTS];
static SIZE_BLOCKS: [AtomicUsize; SIZE_SLOTS] = [const { AtomicUsize::new(0) }; SIZE_SLOTS];

// The same blocks by tag and size together: whose the blocks of one size are.
static CROSS_BYTES: [[AtomicUsize; SIZE_SLOTS]; TAG_SLOTS] = [const { [const { AtomicUsize::new(0) }; SIZE_SLOTS] }; TAG_SLOTS];
static CROSS_BLOCKS: [[AtomicUsize; SIZE_SLOTS]; TAG_SLOTS] = [const { [const { AtomicUsize::new(0) }; SIZE_SLOTS] }; TAG_SLOTS];

fn size_slot(size: usize) -> usize {
    if size <= 512 { return (size.max(1) - 1) / 16; }
    (22 + (usize::BITS - (size - 1).leading_zeros()) as usize).min(SIZE_SLOTS - 1)
}

fn size_limit(slot: usize) -> usize {
    if slot < 32 { (slot + 1) * 16 } else { 1 << (slot - 22) }
}

fn current_tag() -> u32 {
    TAG.try_with(|t| t.get()).unwrap_or(0)
}

fn note(tag: u32, size: usize, born: bool) {
    let (tag, slot) = ((tag as usize).min(TAG_SLOTS - 1), size_slot(size));
    if born {
        TAG_BYTES[tag].fetch_add(size, Ordering::Relaxed);
        TAG_BLOCKS[tag].fetch_add(1, Ordering::Relaxed);
        SIZE_BYTES[slot].fetch_add(size, Ordering::Relaxed);
        SIZE_BLOCKS[slot].fetch_add(1, Ordering::Relaxed);
        CROSS_BYTES[tag][slot].fetch_add(size, Ordering::Relaxed);
        CROSS_BLOCKS[tag][slot].fetch_add(1, Ordering::Relaxed);
    } else {
        TAG_BYTES[tag].fetch_sub(size, Ordering::Relaxed);
        TAG_BLOCKS[tag].fetch_sub(1, Ordering::Relaxed);
        SIZE_BYTES[slot].fetch_sub(size, Ordering::Relaxed);
        SIZE_BLOCKS[slot].fetch_sub(1, Ordering::Relaxed);
        CROSS_BYTES[tag][slot].fetch_sub(size, Ordering::Relaxed);
        CROSS_BLOCKS[tag][slot].fetch_sub(1, Ordering::Relaxed);
    }
}

/// The layout actually asked of the system: the block with a header in front, when the
/// header's own alignment is enough for it.
fn wide(layout: Layout) -> Option<Layout> {
    if layout.align() > HEADER { return None; }
    Layout::from_size_align(layout.size() + HEADER, HEADER).ok()
}

fn add(size: usize) {
    let now = CURRENT.fetch_add(size, Ordering::Relaxed) + size;
    PEAK.fetch_max(now, Ordering::Relaxed);
}

fn track(ptr: *mut u8, size: usize) {
    if size < LARGE || ptr.is_null() { return; }
    let tag = current_tag();
    if let Ok(mut live) = LIVE.lock() {
        if let Some(slot) = live.iter_mut().find(|s| s.0 == 0) { *slot = (ptr as usize, size, tag); }
    }
}

fn untrack(ptr: *mut u8, size: usize) {
    if size < LARGE { return; }
    if let Ok(mut live) = LIVE.lock() {
        if let Some(slot) = live.iter_mut().find(|s| s.0 == ptr as usize) { *slot = (0, 0, 0); }
    }
}

/// Hands out `base` (a block with room for the header) as a tagged block of `size` bytes.
unsafe fn born(base: *mut u8, size: usize) -> *mut u8 {
    if base.is_null() { return base; }
    let tag = current_tag();
    (base as *mut u32).write(tag);
    let ptr = base.add(HEADER);
    add(size);
    note(tag, size, true);
    track(ptr, size);
    ptr
}

unsafe fn alloc_with(layout: Layout, zeroed: bool) -> *mut u8 {
    called(layout.size());
    let ask = |l| if zeroed { System.alloc_zeroed(l) } else { System.alloc(l) };
    if let Some(wide) = wide(layout) {
        return born(ask(wide), layout.size());
    }
    let ptr = ask(layout);
    if !ptr.is_null() { add(layout.size()); note(0, layout.size(), true); track(ptr, layout.size()); }
    ptr
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 { alloc_with(layout, false) }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 { alloc_with(layout, true) }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        untrack(ptr, layout.size());
        CURRENT.fetch_sub(layout.size(), Ordering::Relaxed);
        match wide(layout) {
            Some(wide) => {
                let base = ptr.sub(HEADER);
                note((base as *const u32).read(), layout.size(), false);
                System.dealloc(base, wide);
            }
            None => {
                note(0, layout.size(), false);
                System.dealloc(ptr, layout);
            }
        }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        called(size);
        let (tag, moved) = match wide(layout) {
            None => (0, System.realloc(ptr, layout, size)),
            Some(wide) => {
                let base = ptr.sub(HEADER);
                // The block keeps the tag it was born under: growing it is not a new owner.
                let tag = (base as *const u32).read();
                let next = System.realloc(base, wide, size + HEADER);
                (tag, if next.is_null() { next } else { next.add(HEADER) })
            }
        };
        if moved.is_null() { return moved; }
        untrack(ptr, layout.size());
        CURRENT.fetch_sub(layout.size(), Ordering::Relaxed);
        note(tag, layout.size(), false);
        add(size);
        note(tag, size, true);
        track(moved, size);
        moved
    }
}

pub fn tag<R>(name: &'static str, f: impl FnOnce() -> R) -> R {
    let id = {
        let mut tags = TAGS.lock().unwrap();
        match tags.iter().position(|t| *t == name) {
            Some(i) => i + 1,
            None => { tags.push(name); tags.len() }
        }
    };
    let previous = TAG.with(|t| t.replace(id as u32));
    let result = f();
    TAG.with(|t| t.set(previous));
    result
}

#[repr(C)]
struct Counters {
    cb: u32,
    faults: u32,
    peak_ws: usize,
    ws: usize,
    qpp: usize,
    qp: usize,
    qnpp: usize,
    qnp: usize,
    pagefile: usize,
    peak_pagefile: usize,
    private_usage: usize,
}

#[repr(C)]
struct HeapEntry {
    data: *mut c_void,
    size: u32,
    overhead: u8,
    region: u8,
    flags: u16,
    committed: u32,
    uncommitted: u32,
    first: *mut c_void,
    last: *mut c_void,
}

#[repr(C)]
struct Mbi {
    base: usize,
    allocation: usize,
    allocation_protect: u32,
    partition: u16,
    size: usize,
    state: u32,
    protect: u32,
    kind: u32,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
    fn K32GetProcessMemoryInfo(process: *mut c_void, counters: *mut Counters, cb: u32) -> i32;
    fn GetProcessHeaps(count: u32, heaps: *mut *mut c_void) -> u32;
    fn GetProcessHeap() -> *mut c_void;
    fn HeapLock(heap: *mut c_void) -> i32;
    fn HeapUnlock(heap: *mut c_void) -> i32;
    fn HeapWalk(heap: *mut c_void, entry: *mut HeapEntry) -> i32;
    fn VirtualQuery(address: *const c_void, info: *mut Mbi, length: usize) -> usize;
}

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

fn mib(bytes: usize) -> f64 { bytes as f64 / 1048576.0 }

fn process_counters() -> Counters {
    let mut c: Counters = unsafe { std::mem::zeroed() };
    c.cb = std::mem::size_of::<Counters>() as u32;
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    c
}

pub fn commit() -> f64 {
    mib(process_counters().private_usage)
}

pub fn checkpoint(label: &str) {
    if !enabled() { return; }
    let c = process_counters();
    eprintln!(
        "mem {label}: commit={:.2} peak_commit={:.2} ws={:.2} rust={:.2} rust_peak={:.2}",
        mib(c.private_usage), mib(c.peak_pagefile), mib(c.ws), mib(CURRENT.load(Ordering::Relaxed)), mib(PEAK.load(Ordering::Relaxed))
    );
}

fn tag_name<'a>(tags: &[&'a str], id: usize) -> &'a str {
    if id == 0 { "untagged" } else { tags.get(id - 1).copied().unwrap_or("?") }
}

pub fn report(label: &str, video: Option<(u64, u64)>) {
    if !enabled() { return; }
    checkpoint(label);
    if let Some((local, nonlocal)) = video {
        eprintln!("  video local={:.2} nonlocal={:.2}", mib(local as usize), mib(nonlocal as usize));
    }
    let mut large: Vec<(usize, u32)> = LIVE.lock().unwrap().iter().filter(|s| s.0 != 0).map(|s| (s.1, s.2)).collect();
    large.sort_by(|a, b| b.0.cmp(&a.0));
    let tags = TAGS.lock().unwrap().clone();
    let mut by_tag: Vec<(&str, usize, usize)> = Vec::new();
    for (size, tag) in &large {
        let name = tag_name(&tags, *tag as usize);
        match by_tag.iter_mut().find(|t| t.0 == name) {
            Some(t) => { t.1 += size; t.2 += 1; }
            None => by_tag.push((name, *size, 1)),
        }
    }
    for (name, size, count) in by_tag {
        eprintln!("  rust large {name}: {:.2} MiB in {count}", mib(size));
    }
    let mut owners: Vec<(usize, usize, usize)> = (0..TAG_SLOTS)
        .map(|i| (TAG_BYTES[i].load(Ordering::Relaxed), TAG_BLOCKS[i].load(Ordering::Relaxed), i))
        .filter(|owner| owner.1 > 0)
        .collect();
    owners.sort_by(|a, b| b.0.cmp(&a.0));
    for (bytes, blocks, i) in owners {
        let name = tag_name(&tags, i);
        eprintln!("  rust live {name}: {:.2} MiB in {blocks} blocks", mib(bytes));
        if bytes < 64 * 1024 { continue; }
        let mut slots: Vec<(usize, usize, usize)> = (0..SIZE_SLOTS)
            .map(|slot| (CROSS_BYTES[i][slot].load(Ordering::Relaxed), CROSS_BLOCKS[i][slot].load(Ordering::Relaxed), slot))
            .filter(|slot| slot.1 > 0)
            .collect();
        slots.sort_by(|a, b| b.0.cmp(&a.0));
        let parts: Vec<String> = slots.iter().take(8)
            .map(|(bytes, blocks, slot)| format!("<={} {:.2} MiB/{blocks}", size_limit(*slot), mib(*bytes)))
            .collect();
        eprintln!("    {name} by size: {}", parts.join(", "));
    }
    {
        use crate::element::{ButtonNode, CanvasNode, ContainerNode, InputNode, ReactiveNode, ShowNode, Style, TextNode};
        use std::mem::size_of;
        eprintln!(
            "  node sizes: container={} text={} button={} show={} reactive={} input={} canvas={} style={}",
            size_of::<ContainerNode>(), size_of::<TextNode>(), size_of::<ButtonNode>(), size_of::<ShowNode>(),
            size_of::<ReactiveNode>(), size_of::<InputNode>(), size_of::<CanvasNode>(), size_of::<Style>(),
        );
    }
    let mut calls: Vec<(usize, usize, usize)> = (0..TAG_SLOTS)
        .map(|i| (TAG_CALLS[i].swap(0, Ordering::Relaxed), TAG_ASKED[i].swap(0, Ordering::Relaxed), i))
        .filter(|call| call.0 > 0)
        .collect();
    calls.sort_by(|a, b| b.0.cmp(&a.0));
    for (count, bytes, i) in calls {
        let name = tag_name(&tags, i);
        eprintln!("  rust asked {name}: {count} requests, {:.2} MiB", mib(bytes));
    }
    let mut sizes: Vec<(usize, usize, usize)> = (0..SIZE_SLOTS)
        .map(|i| (SIZE_BYTES[i].load(Ordering::Relaxed), SIZE_BLOCKS[i].load(Ordering::Relaxed), i))
        .filter(|size| size.1 > 0)
        .collect();
    sizes.sort_by(|a, b| b.0.cmp(&a.0));
    for (bytes, blocks, i) in sizes.iter().take(16) {
        eprintln!("  rust size <={}: {:.2} MiB in {blocks} blocks", size_limit(*i), mib(*bytes));
    }
    for (size, tag) in large.iter().take(12) {
        let name = tag_name(&tags, *tag as usize);
        eprintln!("    {:>10} {name}", size);
    }
    let mut heaps = [std::ptr::null_mut(); 64];
    let count = unsafe { GetProcessHeaps(64, heaps.as_mut_ptr()) } as usize;
    let process = unsafe { GetProcessHeap() };
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut lines = Vec::new();
    let mut bigs = Vec::new();
    for &heap in &heaps[..count.min(64)] {
        let (mut busy, mut committed, mut blocks, mut big) = (0usize, 0usize, 0usize, 0usize);
        let mut entry: HeapEntry = unsafe { std::mem::zeroed() };
        if unsafe { HeapLock(heap) } == 0 { continue; }
        while unsafe { HeapWalk(heap, &mut entry) } != 0 {
            if entry.flags & 1 != 0 {
                committed += entry.committed as usize;
                ranges.push((entry.data as usize, entry.data as usize + entry.committed as usize + entry.uncommitted as usize));
            } else if entry.flags & 4 != 0 {
                busy += entry.size as usize;
                blocks += 1;
                if entry.size as usize >= 512 * 1024 {
                    big += entry.size as usize;
                    bigs.push(entry.size as usize);
                    ranges.push((entry.data as usize, entry.data as usize + entry.size as usize));
                }
            }
        }
        unsafe { HeapUnlock(heap) };
        lines.push((heap as usize, busy, committed, blocks, big));
    }
    for (heap, busy, committed, blocks, big) in lines {
        if busy + committed < 256 * 1024 { continue; }
        let mark = if heap == process as usize { " (process)" } else { "" };
        eprintln!("  heap {heap:#x}{mark}: busy={:.2} regions={:.2} big={:.2} blocks={blocks}", mib(busy), mib(committed), mib(big));
    }
    bigs.sort_by(|a, b| b.cmp(a));
    eprintln!("  heap big blocks: {:?}", bigs.iter().take(16).collect::<Vec<_>>());
    let mut address = 0usize;
    let mut outside = Vec::new();
    let mut info: Mbi = unsafe { std::mem::zeroed() };
    while address < 0x7fff_ffff_0000 {
        if unsafe { VirtualQuery(address as *const c_void, &mut info, std::mem::size_of::<Mbi>()) } == 0 { break; }
        if info.size == 0 { break; }
        address = info.base + info.size;
        if info.state != 0x1000 || info.kind != 0x20000 { continue; }
        if ranges.iter().any(|r| info.base >= r.0 && info.base < r.1.max(r.0 + 1) || info.allocation >= r.0 && info.allocation < r.1) { continue; }
        outside.push((info.size, info.base, info.allocation, info.protect));
    }
    let total: usize = outside.iter().map(|o| o.0).sum();
    outside.sort_by(|a, b| b.0.cmp(&a.0));
    eprintln!("  private outside heaps: {:.2} MiB in {} regions", mib(total), outside.len());
    for (size, base, allocation, protect) in outside.iter().take(14) {
        eprintln!("    {:>8.2} MiB base={base:#x} alloc={allocation:#x} prot={protect:#x}", mib(*size));
    }
}
