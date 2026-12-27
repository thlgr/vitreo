use super::shader::{Sampling, Texture, LOOSE_SLOTS};
use std::time::{Duration, Instant};

const KEPT_BIND_GROUPS: usize = 32;
const SURFACE_BUDGET: usize = 128 * 1024 * 1024;
const SURFACE_LIFETIME: Duration = Duration::from_secs(1);
const SHADOW_BUDGET: usize = 32 * 1024 * 1024;
const SHADOW_LIFETIME: Duration = Duration::from_secs(1);

pub(crate) fn rgba_bytes((width, height): (u32, u32)) -> usize {
    width as usize * height as usize * 4
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct BindGroupKey {
    serials: [u64; LOOSE_SLOTS + 2],
    len: usize,
    sampling: Sampling,
}

impl BindGroupKey {
    pub fn new(serials: impl IntoIterator<Item = u64>, sampling: Sampling) -> Self {
        let mut key = Self { serials: [0; LOOSE_SLOTS + 2], len: 0, sampling };
        for serial in serials {
            key.serials[key.len] = serial;
            key.len += 1;
        }
        key
    }

    pub fn reads(&self) -> &[u64] {
        &self.serials[..self.len]
    }
}

pub(crate) struct BindGroupCache<G>(Vec<(BindGroupKey, G)>);

impl<G> BindGroupCache<G> {
    pub fn new() -> Self {
        Self(Vec::new())
    }

    pub fn get_or_insert(&mut self, key: BindGroupKey, make: impl FnOnce() -> G) -> &G {
        match self.0.iter().position(|(held, _)| *held == key) {
            Some(index) => self.0[..=index].rotate_right(1),
            None => {
                self.0.truncate(KEPT_BIND_GROUPS - 1);
                self.0.insert(0, (key, make()));
            }
        }
        &self.0[0].1
    }

    pub fn forget(&mut self, serial: u64) {
        self.0.retain(|(key, _)| !key.reads().contains(&serial));
    }
}

struct SurfaceSlot<T> {
    item: T,
    size: (u32, u32),
    in_use: bool,
    last_used: u64,
    used_at: Instant,
}

pub(crate) struct SurfacePool<T> {
    slots: Vec<Option<SurfaceSlot<T>>>,
    bytes: usize,
    clock: u64,
}

impl<T> SurfacePool<T> {
    pub fn new() -> Self {
        Self { slots: Vec::new(), bytes: 0, clock: 0 }
    }

    pub fn get(&self, index: usize) -> &T {
        &self.slots[index].as_ref().unwrap().item
    }

    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn free_slots(&self) -> impl Iterator<Item = (usize, &SurfaceSlot<T>)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(index, slot)| slot.as_ref().map(|slot| (index, slot)))
            .filter(|(_, slot)| !slot.in_use)
    }

    fn checkout(&mut self, index: usize) -> usize {
        let clock = self.tick();
        let slot = self.slots[index].as_mut().unwrap();
        slot.in_use = true;
        slot.last_used = clock;
        slot.used_at = Instant::now();
        index
    }

    fn newest_exact(&self, size: (u32, u32)) -> Option<usize> {
        self.free_slots()
            .filter(|(_, slot)| slot.size == size)
            .max_by(|(a_idx, a), (b_idx, b)| a.last_used.cmp(&b.last_used).then_with(|| b_idx.cmp(a_idx)))
            .map(|(index, _)| index)
    }

    pub fn reuse_exact(&mut self, size: (u32, u32)) -> Option<usize> {
        let index = self.newest_exact(size)?;
        Some(self.checkout(index))
    }

    pub fn take_exact(&mut self, size: (u32, u32)) -> Option<T> {
        let index = self.newest_exact(size)?;
        Some(self.remove(index))
    }

    pub fn reuse_smallest_fit(&mut self, size: (u32, u32)) -> Option<usize> {
        self.reuse_fit_within(size, usize::MAX)
    }

    pub fn reuse_fit_within(&mut self, size: (u32, u32), max_bytes: usize) -> Option<usize> {
        let index = self
            .free_slots()
            .filter(|(_, slot)| {
                slot.size.0 >= size.0 && slot.size.1 >= size.1 && rgba_bytes(slot.size) <= max_bytes
            })
            .min_by_key(|(_, slot)| rgba_bytes(slot.size))?
            .0;
        Some(self.checkout(index))
    }

    pub fn evict_to_fit(&mut self, wanted_bytes: usize, mut on_evict: impl FnMut(T)) -> bool {
        while self.bytes + wanted_bytes > SURFACE_BUDGET {
            let Some((index, _)) = self.free_slots().min_by_key(|(_, slot)| slot.last_used) else {
                return false;
            };
            on_evict(self.remove(index));
        }
        true
    }

    pub fn insert(&mut self, item: T, size: (u32, u32)) -> usize {
        self.store(item, size, true, Instant::now())
    }

    pub fn park(&mut self, item: T, size: (u32, u32), now: Instant, mut on_evict: impl FnMut(T)) {
        let wanted = rgba_bytes(size);
        if wanted > SURFACE_BUDGET || !self.evict_to_fit(wanted, &mut on_evict) {
            on_evict(item);
            return;
        }
        self.store(item, size, false, now);
    }

    fn store(&mut self, item: T, size: (u32, u32), in_use: bool, used_at: Instant) -> usize {
        self.bytes += rgba_bytes(size);
        let slot = Some(SurfaceSlot { item, size, in_use, last_used: self.tick(), used_at });
        match self.slots.iter().position(Option::is_none) {
            Some(index) => {
                self.slots[index] = slot;
                index
            }
            None => {
                self.slots.push(slot);
                self.slots.len() - 1
            }
        }
    }

    pub fn remove(&mut self, index: usize) -> T {
        let slot = self.slots[index].take().unwrap();
        self.bytes -= rgba_bytes(slot.size);
        slot.item
    }

    pub fn release(&mut self, index: usize) {
        if let Some(slot) = &mut self.slots[index] {
            slot.in_use = false;
            slot.last_used = self.clock;
        }
    }

    pub fn release_all(&mut self) {
        for index in 0..self.slots.len() {
            self.release(index);
        }
    }

    pub fn trim(&mut self, now: Instant, mut on_evict: impl FnMut(T)) -> bool {
        for slot in &mut self.slots {
            if let Some(old) = slot
                .take_if(|slot| !slot.in_use && now.saturating_duration_since(slot.used_at) >= SURFACE_LIFETIME)
            {
                self.bytes -= rgba_bytes(old.size);
                on_evict(old.item);
            }
        }
        while self.slots.last().is_some_and(Option::is_none) {
            self.slots.pop();
        }
        !self.slots.is_empty()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ShadowKey {
    pub width: u32,
    pub height: u32,
    pub blur: i32,
    pub shape_radius: i32,
}

struct ShadowEntry<T> {
    texture: T,
    bytes: usize,
    key: ShadowKey,
    last_used: u64,
    used_at: Instant,
}

pub(crate) struct ShadowCache<T = Texture> {
    entries: Vec<ShadowEntry<T>>,
    bytes: usize,
    clock: u64,
}

impl<T: Clone> ShadowCache<T> {
    pub fn new() -> Self {
        Self { entries: Vec::new(), bytes: 0, clock: 0 }
    }

    pub fn fits_budget(&self, bytes: usize) -> bool {
        bytes <= SHADOW_BUDGET
    }

    pub fn get(&mut self, key: ShadowKey) -> Option<T> {
        self.clock += 1;
        let now = self.clock;
        let entry = self.entries.iter_mut().find(|entry| entry.key == key)?;
        entry.last_used = now;
        entry.used_at = Instant::now();
        Some(entry.texture.clone())
    }

    pub fn evict_one_for(&mut self, wanted_bytes: usize) -> Option<T> {
        if self.bytes + wanted_bytes <= SHADOW_BUDGET {
            return None;
        }
        let (index, _) = self.entries.iter().enumerate().min_by_key(|(_, entry)| entry.last_used)?;
        let evicted = self.entries.swap_remove(index);
        self.bytes -= evicted.bytes;
        Some(evicted.texture)
    }

    pub fn insert(&mut self, key: ShadowKey, texture: T, bytes: usize) {
        self.insert_at(key, texture, bytes, Instant::now());
    }

    fn insert_at(&mut self, key: ShadowKey, texture: T, bytes: usize, used_at: Instant) {
        self.clock += 1;
        self.bytes += bytes;
        self.entries.push(ShadowEntry { texture, bytes, key, last_used: self.clock, used_at });
    }

    pub fn trim(&mut self, now: Instant, mut on_evict: impl FnMut(T)) -> bool {
        let mut index = 0;
        while index < self.entries.len() {
            if now.saturating_duration_since(self.entries[index].used_at) >= SHADOW_LIFETIME {
                let expired = self.entries.swap_remove(index);
                self.bytes -= expired.bytes;
                on_evict(expired.texture);
            } else {
                index += 1;
            }
        }
        !self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: usize = 1024 * 1024;

    #[test]
    fn a_bind_group_is_made_once_and_forgotten_with_any_of_its_textures() {
        let mut groups = BindGroupCache::new();
        let key = |loose: &[u64], sampling| BindGroupKey::new([1, 2].into_iter().chain(loose.iter().copied()), sampling);
        let (linear, nearest) = (Sampling::Linear, Sampling::Nearest);
        assert_eq!(*groups.get_or_insert(key(&[7], linear), || 'a'), 'a');
        assert_eq!(*groups.get_or_insert(key(&[7], nearest), || 'b'), 'b');
        assert_eq!(*groups.get_or_insert(key(&[7, 8], linear), || 'c'), 'c');
        assert_eq!(*groups.get_or_insert(key(&[7], linear), || unreachable!()), 'a');
        assert_eq!(key(&[7, 8], linear).reads(), [1, 2, 7, 8]);
        groups.forget(8);
        assert_eq!(groups.0.iter().map(|(_, group)| *group).collect::<String>(), "ab");
        // Unused slots hold 0, which never names a real texture.
        groups.forget(0);
        assert_eq!(groups.0.len(), 2);
        groups.forget(2);
        assert!(groups.0.is_empty());
    }

    #[test]
    fn the_bind_groups_used_last_are_kept() {
        let mut groups = BindGroupCache::new();
        for serial in 0..KEPT_BIND_GROUPS as u64 + 5 {
            groups.get_or_insert(BindGroupKey::new([100, 101, serial], Sampling::Linear), || serial);
            groups.get_or_insert(BindGroupKey::new([100, 101, 0], Sampling::Linear), || 0);
        }
        assert_eq!(groups.0.len(), KEPT_BIND_GROUPS);
        assert!(groups.0.iter().any(|(_, serial)| *serial == 0));
        assert!(!groups.0.iter().any(|(_, serial)| *serial == 1));
    }

    #[test]
    fn a_surface_is_lent_to_one_user_at_a_time() {
        let mut pool = SurfacePool::new();
        let first = pool.insert('a', (64, 32));
        assert!(pool.reuse_exact((64, 32)).is_none());
        pool.release(first);
        assert!(pool.reuse_exact((32, 32)).is_none(), "only the exact size is used again");
        assert_eq!(pool.reuse_exact((64, 32)), Some(first));
        let large = pool.insert('b', (256, 256));
        pool.release_all();
        assert_eq!(pool.reuse_smallest_fit((20, 20)), Some(first), "the smallest that holds it");
        assert_eq!(pool.reuse_smallest_fit((20, 20)), Some(large));
        assert!(pool.reuse_smallest_fit((20, 20)).is_none());
        pool.release_all();
        assert!(pool.reuse_fit_within((20, 20), 4096).is_none(), "skips surfaces beyond max_bytes");
        assert_eq!(pool.reuse_fit_within((20, 20), 8192), Some(first));
    }

    #[test]
    fn the_budget_drops_the_longest_unused() {
        let mut pool = SurfacePool::new();
        let slots = ['a', 'b', 'c'].map(|name| pool.insert(name, (4096, 2560)));
        assert_eq!(pool.bytes, 120 * MB);
        assert!(!pool.evict_to_fit(16 * MB, |_| {}), "all of them are lent");
        for index in [slots[1], slots[0], slots[2]] {
            pool.release(index);
        }
        assert_eq!(pool.reuse_exact((4096, 2560)), Some(slots[0]));
        pool.tick();
        pool.release(slots[0]);
        let mut gone = Vec::new();
        assert!(pool.evict_to_fit(16 * MB, |name| gone.push(name)));
        assert_eq!(gone, ['b']);
        assert_eq!(pool.bytes, 80 * MB);
        assert!(pool.slots[slots[0]].is_some(), "the one used last stays");
    }

    #[test]
    fn a_second_of_idleness_frees_a_surface() {
        let mut pool = SurfacePool::new();
        let (idle, lent) = (pool.insert('a', (8, 8)), pool.insert('b', (8, 8)));
        pool.release(idle);
        assert!(pool.trim(Instant::now(), |_| {}));
        assert!(pool.slots[idle].is_some());
        let later = Instant::now() + SURFACE_LIFETIME;
        let mut gone = Vec::new();
        assert!(pool.trim(later, |name| gone.push(name)), "a lent one stays");
        assert_eq!(gone, ['a'], "whoever names it hears of it");
        assert!(pool.slots[idle].is_none());
        pool.release(lent);
        assert!(!pool.trim(later, |_| {}));
        assert_eq!(pool.bytes, 0);
    }

    #[test]
    fn parked_layers_reuse_the_newest_of_matching_size() {
        let now = Instant::now();
        let mut pool = SurfacePool::new();
        for (name, size) in [('a', (8, 4)), ('b', (4, 8)), ('c', (8, 4))] {
            pool.park(name, size, now, |_| unreachable!());
        }
        assert_eq!(pool.take_exact((8, 8)), None);
        assert_eq!(pool.take_exact((8, 4)), Some('c'));
        assert_eq!(pool.take_exact((8, 4)), Some('a'));
        assert_eq!(pool.take_exact((8, 4)), None);
        assert_eq!(pool.take_exact((4, 8)), Some('b'));
        assert_eq!(pool.bytes, 0);
    }

    #[test]
    fn idle_shadows_expire_after_lifetime() {
        let start = Instant::now();
        let mut cache = ShadowCache::new();
        let k1 = ShadowKey { width: 16, height: 16, blur: 4, shape_radius: 2 };
        let k2 = ShadowKey { width: 32, height: 32, blur: 8, shape_radius: 4 };
        cache.insert_at(k1, 'a', 1024, start);
        cache.insert_at(k2, 'b', 4096, start + SHADOW_LIFETIME / 2);
        let mut evicted = Vec::new();
        assert!(cache.trim(start + SHADOW_LIFETIME / 2, |item| evicted.push(item)));
        assert!(evicted.is_empty());
        assert!(cache.trim(start + SHADOW_LIFETIME, |item| evicted.push(item)));
        assert_eq!(evicted, ['a']);
        assert_eq!(cache.bytes, 4096);
        assert!(!cache.trim(start + SHADOW_LIFETIME * 2, |item| evicted.push(item)));
        assert_eq!(evicted, ['a', 'b']);
        assert_eq!(cache.bytes, 0);
    }
}
