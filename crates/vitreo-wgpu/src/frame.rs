use super::gpu::{Gpu, Metric};
use super::shader::{Instance, Shader, Texture};
use std::ops::Range;
use vitreo_core::render::{Color, Status};
use vitreo_core::Rect;

const MIN_INSTANCE_BUFFER: u64 = 64 * 1024;

enum Command {
    Draw {
        target: Texture,
        scissor: [u32; 4],
        items: Range<u32>,
        shader: Shader,
        group: Option<wgpu::BindGroup>,
        overwrite: bool,
    },
    Clear {
        target: Texture,
        color: wgpu::Color,
    },
    Copy {
        from: Texture,
        src_origin: [u32; 2],
        to: Texture,
        dst_origin: [u32; 2],
        size: wgpu::Extent3d,
    },
}

impl Command {
    fn target(&self) -> Option<&Texture> {
        match self {
            Command::Draw { target, .. } | Command::Clear { target, .. } => Some(target),
            Command::Copy { .. } => None,
        }
    }
}

pub(crate) struct Frame {
    commands: Vec<Command>,
    instances: Vec<Instance>,
    used_serials: Vec<u64>,
    instance_buffer: Option<wgpu::Buffer>,
}

impl Frame {
    pub fn new() -> Self {
        Self {
            commands: Vec::new(),
            instances: Vec::new(),
            used_serials: Vec::new(),
            instance_buffer: None,
        }
    }

    pub fn draw(
        &mut self,
        items: &[Instance],
        target: &Texture,
        clip: Rect,
        shader: Shader,
        group: Option<&wgpu::BindGroup>,
        reads: &[u64],
    ) {
        self.push_draw(items, target, clip, shader, group, reads, false);
    }

    pub fn draw_replace(
        &mut self,
        item: Instance,
        target: &Texture,
        shader: Shader,
        group: &wgpu::BindGroup,
        reads: &[u64],
    ) {
        self.drop_trailing_for(target.serial);
        self.push_draw(&[item], target, target.bounds(), shader, Some(group), reads, true);
    }

    fn push_draw(
        &mut self,
        items: &[Instance],
        target: &Texture,
        clip: Rect,
        shader: Shader,
        group: Option<&wgpu::BindGroup>,
        reads: &[u64],
        overwrite: bool,
    ) {
        let clip = clip.intersect(target.bounds());
        if items.is_empty() || clip.w <= 0 || clip.h <= 0 {
            return;
        }
        for &serial in reads {
            self.mark_used(serial);
        }
        self.mark_used(target.serial);
        let inv_target_size = [1.0 / target.size.0 as f32, 1.0 / target.size.1 as f32];
        let first = self.instances.len() as u32;
        self.instances.extend(items.iter().map(|item| Instance { inv_target_size, ..*item }));
        self.commands.push(Command::Draw {
            target: target.clone(),
            scissor: [clip.x as u32, clip.y as u32, clip.w as u32, clip.h as u32],
            items: first..self.instances.len() as u32,
            shader,
            group: group.cloned(),
            overwrite,
        });
    }

    pub fn clear(&mut self, target: &Texture, color: Color) {
        self.drop_trailing_for(target.serial);
        self.mark_used(target.serial);
        let [r, g, b, a] = color.map(|channel| f64::from(channel) / 255.0);
        self.commands.push(Command::Clear { target: target.clone(), color: wgpu::Color { r, g, b, a } });
    }

    fn drop_trailing_for(&mut self, target_serial: u64) {
        while self.commands.last().and_then(Command::target).is_some_and(|last| last.serial == target_serial) {
            if let Some(Command::Draw { items, .. }) = self.commands.pop() {
                self.instances.truncate(items.start as usize);
            }
        }
    }

    pub fn copy(&mut self, from: &Texture, area: Rect, to: &Texture, dst_x: i32, dst_y: i32) {
        let (dx, dy) = (dst_x - area.x, dst_y - area.y);
        let area = area.intersect(from.bounds());
        let dst = Rect { x: area.x + dx, y: area.y + dy, ..area }.intersect(to.bounds());
        if dst.w <= 0 || dst.h <= 0 {
            return;
        }
        self.push_copy(
            from,
            [(dst.x - dx) as u32, (dst.y - dy) as u32],
            to,
            [dst.x as u32, dst.y as u32],
            wgpu::Extent3d { width: dst.w as u32, height: dst.h as u32, depth_or_array_layers: 1 },
        );
    }

    pub fn copy_layers(&mut self, from: &Texture, to: &Texture, layers: u32) {
        let (width, height) = from.size;
        self.push_copy(from, [0; 2], to, [0; 2], wgpu::Extent3d { width, height, depth_or_array_layers: layers });
    }

    fn push_copy(
        &mut self,
        from: &Texture,
        src_origin: [u32; 2],
        to: &Texture,
        dst_origin: [u32; 2],
        size: wgpu::Extent3d,
    ) {
        debug_assert_ne!(from.serial, to.serial);
        self.mark_used(from.serial);
        self.mark_used(to.serial);
        self.commands.push(Command::Copy { from: from.clone(), src_origin, to: to.clone(), dst_origin, size });
    }

    fn mark_used(&mut self, serial: u64) {
        if !self.used_serials.contains(&serial) {
            self.used_serials.push(serial);
        }
    }

    pub fn uses(&self, serial: u64) -> bool {
        self.used_serials.contains(&serial)
    }

    pub fn submit(&mut self, gpu: &Gpu) -> Status {
        if self.commands.is_empty() {
            return Ok(());
        }
        let _timed = gpu.tally.time(Metric::DrawTime);
        gpu.recycle();
        let mut encoder = gpu.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        let result = self.encode_into(gpu, &mut encoder);
        if result.is_ok() {
            gpu.queue.submit([encoder.finish()]);
        }
        self.finish_submit(gpu, result)
    }

    pub fn encode_into(&mut self, gpu: &Gpu, encoder: &mut wgpu::CommandEncoder) -> Status {
        if self.commands.is_empty() {
            return Ok(());
        }
        self.upload_instances(gpu)?;
        let mut index = 0;
        while let Some(command) = self.commands.get(index) {
            match command {
                Command::Copy { from, src_origin, to, dst_origin, size } => {
                    encoder.copy_texture_to_texture(
                        texture_origin(from, *src_origin),
                        texture_origin(to, *dst_origin),
                        *size,
                    );
                    gpu.tally.add(Metric::Copies, 1);
                    index += 1;
                }
                Command::Clear { target, color } => {
                    index = self.encode_render_pass(gpu, encoder, target, wgpu::LoadOp::Clear(*color), index + 1);
                }
                Command::Draw { target, overwrite, .. } => {
                    let load = if *overwrite {
                        // SAFETY: `draw_replace` draws an unblended quad covering the entire target.
                        wgpu::LoadOp::DontCare(unsafe { wgpu::LoadOpDontCare::enabled() })
                    } else {
                        wgpu::LoadOp::Load
                    };
                    index = self.encode_render_pass(gpu, encoder, target, load, index);
                }
            }
        }
        Ok(())
    }

    pub fn finish_submit(&mut self, gpu: &Gpu, encoded: Status) -> Status {
        let status = encoded.and_then(|()| gpu.health.check());
        self.discard();
        if status.is_err() {
            self.instance_buffer = None;
        }
        status
    }

    fn upload_instances(&mut self, gpu: &Gpu) -> Status {
        // SAFETY: `Instance` is `repr(C)`, holds only plain numeric fields, and has no padding.
        let bytes = unsafe {
            std::slice::from_raw_parts(self.instances.as_ptr().cast::<u8>(), std::mem::size_of_val(&self.instances[..]))
        };
        if bytes.is_empty() {
            return Ok(());
        }
        let size = bytes.len() as u64;
        if self.instance_buffer.as_ref().is_some_and(|buffer| buffer.size() < size) {
            self.instance_buffer = None;
        }
        if self.instance_buffer.is_none() {
            let buffer = gpu.guard(|| {
                gpu.device.create_buffer(&wgpu::BufferDescriptor {
                    label: None,
                    size: size.next_power_of_two().max(MIN_INSTANCE_BUFFER),
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            })?;
            self.instance_buffer = Some(buffer);
        }
        gpu.queue.write_buffer(self.instance_buffer.as_ref().unwrap(), 0, bytes);
        Ok(())
    }

    fn encode_render_pass(
        &self,
        gpu: &Gpu,
        encoder: &mut wgpu::CommandEncoder,
        target: &Texture,
        load: wgpu::LoadOp<wgpu::Color>,
        mut index: usize,
    ) -> usize {
        let mut pass = begin_render_pass(encoder, &target.view, load);
        gpu.tally.add(Metric::RenderPasses, 1);
        if let Some(buffer) = &self.instance_buffer {
            pass.set_vertex_buffer(0, buffer.slice(..));
        }
        let mut bound_shader = None;
        let mut bound_group = None;
        let mut bound_scissor = None;
        while let Some(Command::Draw { target: next, scissor, items, shader, group, .. }) = self.commands.get(index) {
            if next.serial != target.serial {
                break;
            }
            if bound_shader != Some(*shader) {
                pass.set_pipeline(gpu.pipeline(*shader));
                bound_shader = Some(*shader);
            }
            if let Some(group) = group {
                if bound_group != Some(group) {
                    pass.set_bind_group(0, group, &[]);
                    bound_group = Some(group);
                }
            }
            if bound_scissor != Some(*scissor) {
                let [x, y, width, height] = *scissor;
                pass.set_scissor_rect(x, y, width, height);
                bound_scissor = Some(*scissor);
            }
            pass.draw(0..4, items.clone());
            gpu.tally.add(Metric::DrawCalls, 1);
            index += 1;
        }
        index
    }

    pub fn discard(&mut self) {
        self.commands.clear();
        self.instances.clear();
        self.used_serials.clear();
    }

    pub fn trim(&mut self) {
        self.commands.shrink_to_fit();
        self.instances.shrink_to_fit();
        self.used_serials.shrink_to_fit();
        self.instance_buffer = None;
    }
}

pub(crate) fn begin_render_pass<'a>(
    encoder: &'a mut wgpu::CommandEncoder,
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
) -> wgpu::RenderPass<'a> {
    encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: None,
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

fn texture_origin(texture: &Texture, [x, y]: [u32; 2]) -> wgpu::TexelCopyTextureInfo<'_> {
    wgpu::TexelCopyTextureInfo {
        texture: &texture.raw,
        mip_level: 0,
        origin: wgpu::Origin3d { x, y, z: 0 },
        aspect: wgpu::TextureAspect::All,
    }
}
