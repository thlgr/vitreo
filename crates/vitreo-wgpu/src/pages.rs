use super::frame::Frame;
use super::gpu::Gpu;
use super::shader::{Texture, TextureKind};
use vitreo_core::render::Error;

pub(crate) const PAGE_SIDE: u32 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LayerSlot {
    pub index: u32,
    pub dirty: bool,
}

pub(crate) struct Pages {
    array: Texture,
    layers: Layers,
}

impl Pages {
    pub fn new(gpu: &Gpu, kind: TextureKind) -> Result<Self, Error> {
        let layers = Layers::new();
        Ok(Self { array: gpu.array(PAGE_SIDE, layers.count, kind)?, layers })
    }

    pub fn array(&self) -> &Texture {
        &self.array
    }

    // Growing replaces `array()` and queues a layer copy in `frame`; callers must flush batches
    // beforehand, forget the old serial if it changed, and submit before discarding the frame.
    pub fn take(&mut self, gpu: &Gpu, frame: &mut Frame) -> Result<Option<LayerSlot>, Error> {
        if let Some(slot) = self.layers.take() {
            return Ok(Some(slot));
        }
        let Some(count) = self.layers.next_count(gpu.max_layers) else {
            return Ok(None);
        };
        let array = gpu.array(PAGE_SIDE, count, self.array.kind)?;
        frame.copy_layers(&self.array, &array, self.layers.count);
        self.array = array;
        self.layers.grow(count);
        Ok(self.layers.take())
    }

    pub fn give(&mut self, index: u32) {
        self.layers.give(index);
    }
}

struct Layers {
    count: u32,
    free: Vec<LayerSlot>,
}

impl Layers {
    fn new() -> Self {
        Self { count: 1, free: vec![LayerSlot { index: 0, dirty: false }] }
    }

    fn take(&mut self) -> Option<LayerSlot> {
        self.free.pop()
    }

    fn give(&mut self, index: u32) {
        debug_assert!(index < self.count && !self.free.iter().any(|slot| slot.index == index));
        self.free.push(LayerSlot { index, dirty: true });
    }

    fn next_count(&self, limit: u32) -> Option<u32> {
        (self.count < limit).then(|| (self.count * 2).min(limit))
    }

    fn grow(&mut self, count: u32) {
        self.free.extend((self.count..count).rev().map(|index| LayerSlot { index, dirty: false }));
        self.count = count;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layers_double_up_to_the_limit_and_come_back() {
        let mut layers = Layers::new();
        let mut taken = Vec::new();
        let mut sizes = Vec::new();
        loop {
            if let Some(slot) = layers.take() {
                assert!(!slot.dirty);
                taken.push(slot.index);
            } else if let Some(count) = layers.next_count(6) {
                layers.grow(count);
                sizes.push(count);
            } else {
                break;
            }
        }
        assert_eq!(sizes, [2, 4, 6]);
        assert_eq!(taken, [0, 1, 2, 3, 4, 5]);
        layers.give(3);
        assert_eq!(layers.take(), Some(LayerSlot { index: 3, dirty: true }));
        assert_eq!(layers.take(), None);
    }
}
