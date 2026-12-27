#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn main() {}

#[cfg(any(target_os = "windows", target_os = "linux"))]
mod demo {
    use vitreo::render::{
        self, Acquire, Backend, Config, Contents, Draw, Error, Factory, Format, Init, Limits,
        Pacing, Pass, Resource, ResourceTable, Status, Target, Usage,
    };
    use vitreo::win::{self, NativeWindow};
    use vitreo::{button, column, signal, text, widget, Element, PixelSurface, Rect, Widget, Window};
    use vitreo_image::img;
    use std::fs;
    use std::io;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;
    use std::sync::OnceLock;

    static STATS: OnceLock<Mutex<Stats>> = OnceLock::new();
    static IMAGE_PATH: OnceLock<PathBuf> = OnceLock::new();
    static SURFACE_LOSS_INJECTED: AtomicBool = AtomicBool::new(false);
    static DEVICE_LOSS_INJECTED: AtomicBool = AtomicBool::new(false);
    static EXTERNAL_MODE: AtomicBool = AtomicBool::new(false);

    #[derive(Default)]
    struct Stats {
        factories: usize,
        drops: usize,
        configurations: usize,
        resource_creates: usize,
        uploads: usize,
        destroys: usize,
        submit_calls: usize,
        successful_submits: usize,
        draw_commands: usize,
        presents: usize,
        validated_passes: usize,
        saw_texture_target: bool,
        saw_image: bool,
        saw_rounded_clip: bool,
        saw_backdrop: bool,
        drew_after_update: bool,
        equal_write_skipped_submit: bool,
    }

    fn stats() -> &'static Mutex<Stats> {
        STATS.get_or_init(|| Mutex::new(Stats::default()))
    }

    struct Recorder {
        size: render::Size,
        resources: Option<ResourceTable>,
        first_frame: bool,
    }

    struct SurfaceWidget(PixelSurface);

    impl Widget for SurfaceWidget {
        fn paint(&self, bounds: Rect) {
            self.0.draw(bounds);
        }
    }

    impl Drop for Recorder {
        fn drop(&mut self) {
            stats().lock().unwrap().drops += 1;
        }
    }

    impl Backend for Recorder {
        fn limits(&self) -> Limits {
            Limits {
                texture: [4096, 4096],
                render_target: [4096, 4096],
            }
        }

        fn configure(&mut self, config: &Config) -> Result<Pacing, Error> {
            if config.size[0] == 0 || config.size[1] == 0 {
                return Err(Error::InvalidArgument("zero-sized surface"));
            }
            self.size = config.size;
            stats().lock().unwrap().configurations += 1;
            Ok(Pacing::HostTimed)
        }

        fn accepts(&self, _format: Format, _usage: Usage) -> bool {
            true
        }

        fn resource(&mut self, op: Resource<'_>) -> Status {
            if self.resources.is_none() {
                if let Resource::Create { id, .. } = op {
                    self.resources = Some(ResourceTable::new(
                        id.window(),
                        id.generation(),
                        self.limits(),
                    ));
                }
            }
            let table = self
                .resources
                .as_mut()
                .ok_or(Error::InvalidArgument("resource table has no owner ID"))?;
            table.validate_resource(&op)?;
            table.commit_resource(&op)?;
            let mut stats = stats().lock().unwrap();
            match op {
                Resource::Create { .. } => stats.resource_creates += 1,
                Resource::Write { .. } => stats.uploads += 1,
                Resource::Destroy(_) => stats.destroys += 1,
            }
            Ok(())
        }

        fn acquire(&mut self) -> Result<Acquire, Error> {
            if !SURFACE_LOSS_INJECTED.swap(true, Ordering::AcqRel) {
                return Err(Error::SurfaceLost);
            }
            let contents = if self.first_frame {
                self.first_frame = false;
                Contents::Unknown
            } else {
                Contents::Previous
            };
            Ok(Acquire::Ready(contents))
        }

        fn submit(&mut self, pass: Pass<'_>) -> Status {
            stats().lock().unwrap().submit_calls += 1;
            if !DEVICE_LOSS_INJECTED.swap(true, Ordering::AcqRel) {
                return Err(Error::DeviceLost);
            }
            let temporary;
            let resources = match self.resources.as_ref() {
                Some(resources) => resources,
                None => {
                    let owner = pass.draws.iter().find_map(|draw| match draw {
                        Draw::Image { id, .. } => Some(*id),
                        Draw::Text { glyphs, .. } => glyphs.first().map(|glyph| glyph.atlas),
                        _ => None,
                    });
                    temporary = ResourceTable::new(
                        owner.map_or(0, render::Id::window),
                        owner.map_or(0, render::Id::generation),
                        self.limits(),
                    );
                    &temporary
                }
            };
            resources.validate_pass(&pass, self.size)?;
            let count = pass.draws.len();
            let mut stats = stats().lock().unwrap();
            stats.validated_passes += 1;
            stats.saw_texture_target |= matches!(pass.target, Target::Texture(_));
            stats.saw_image |= pass
                .draws
                .iter()
                .any(|draw| matches!(draw, Draw::Image { .. }));
            stats.saw_rounded_clip |= pass
                .draws
                .iter()
                .any(|draw| matches!(draw, Draw::PushClip { radius, .. } if *radius > 0.0));
            stats.saw_backdrop |= pass
                .draws
                .iter()
                .any(|draw| matches!(draw, Draw::Backdrop { .. }));
            drop(stats);
            self.on_successful_submit(count);
            Ok(())
        }

        fn present(&mut self, _damage: &[render::Pixels]) -> Status {
            stats().lock().unwrap().presents += 1;
            Ok(())
        }

        fn abort(&mut self) {}
    }

    impl Recorder {
        fn on_successful_submit(&self, draws: usize) {
            let mut stats = stats().lock().unwrap();
            stats.successful_submits += 1;
            stats.draw_commands += draws;
        }
    }

    fn create_backend(init: Init<NativeWindow>) -> Result<Box<dyn Backend>, Error> {
        #[cfg(target_os = "windows")]
        let _native = init.window.hwnd();
        #[cfg(target_os = "linux")]
        let _native = init.window.window();
        stats().lock().unwrap().factories += 1;
        Ok(Box::new(Recorder {
            size: init.size,
            resources: None,
            first_frame: true,
        }))
    }

    fn image_path() -> &'static PathBuf {
        IMAGE_PATH.get().unwrap()
    }

    fn pixel_widget() -> SurfaceWidget {
        let mut surface = PixelSurface::default();
        surface.set_pixels(
            2,
            2,
            vec![0xFFFF_0000, 0xFF00_FF00, 0xFF00_00FF, 0xFFFF_FF00],
        );
        SurfaceWidget(surface)
    }

    fn app() -> Element {
        let count = signal(0);
        let activate: Rc<dyn Fn()> = Rc::new(move || count.set(count.get() + 1));
        let button_activate = activate.clone();
        if EXTERNAL_MODE.load(Ordering::Acquire) {
            let timer_activate = activate.clone();
            win::after(120, move || timer_activate());
            win::after(500, win::quit);
        } else {
            let timer_activate = activate.clone();
            let tracked_count = count;
            win::after(120, move || {
                let baseline = stats().lock().unwrap().submit_calls;
                timer_activate();
                win::after(220, move || {
                    let after_update = stats().lock().unwrap().submit_calls;
                    tracked_count.set(tracked_count.get_untracked());
                    win::after(120, move || {
                        let mut stats = stats().lock().unwrap();
                        stats.drew_after_update = after_update > baseline;
                        stats.equal_write_skipped_submit = stats.submit_calls == after_update;
                        win::quit();
                    });
                });
            });
        }
        let group = column([
            text(move || format!("Counter: {}", count.get())),
            button("Increment", move || button_activate()),
            img(image_path().clone()).width(48).height(32),
            widget(48, 32, pixel_widget()),
        ])
        .gap(8)
        .padding(16)
        .background(0xFF24_2634)
        .radius(12)
        .overflow_hidden()
        .opacity(0.82);
        column([column([]).height(16).backdrop_blur(2), group])
    }

    pub fn run(mode: Option<&str>) -> io::Result<()> {
        write_image_fixture()?;
        let factory: Factory<NativeWindow> = match mode {
            #[cfg(target_os = "windows")]
            Some("--d3d11") => vitreo_d3d11::backend,
            Some("--wgpu") => vitreo_wgpu::backend,
            _ => create_backend,
        };
        let external_mode = mode.is_some();
        EXTERNAL_MODE.store(external_mode, Ordering::Release);
        #[cfg(target_os = "windows")]
        vitreo_image::set_decoder(vitreo_wic::decode);
        #[cfg(target_os = "linux")]
        vitreo_image::set_decoder(vitreo_image_rs::decode);
        let plugins = vitreo::default_plugins().renderer(factory);
        let result = vitreo::run_with(Window::new("Backend contract", [480, 280]), plugins, app);
        vitreo_image::clear_decoder();
        let _ = fs::remove_file(image_path());
        result?;
        if external_mode {
            return Ok(());
        }
        let stats = stats().lock().unwrap();
        if stats.uploads == 0 {
            return Err(io::Error::other("the host did not deliver an upload"));
        }
        if !stats.drew_after_update || stats.draw_commands == 0 {
            return Err(io::Error::other(
                "the update did not produce recorded draws",
            ));
        }
        if !stats.equal_write_skipped_submit {
            return Err(io::Error::other("an equal signal write submitted a frame"));
        }
        if stats.configurations < 2 || stats.factories < 2 {
            return Err(io::Error::other(
                "surface/device loss recovery was not exercised",
            ));
        }
        if stats.drops < stats.factories {
            return Err(io::Error::other("not every backend instance was released"));
        }
        if !stats.saw_texture_target || !stats.saw_image || !stats.saw_rounded_clip {
            return Err(io::Error::other(
                "the recorder missed a target, image, or rounded clip fixture",
            ));
        }
        if !stats.saw_backdrop {
            return Err(io::Error::other("the recorder missed the backdrop fixture"));
        }
        println!(
            "uploads={} draws={} submits={} presents={} groups={} images={} clips={} backdrops={} recoveries={} releases={}",
            stats.uploads,
            stats.draw_commands,
            stats.successful_submits,
            stats.presents,
            stats.saw_texture_target as usize,
            stats.saw_image as usize,
            stats.saw_rounded_clip as usize,
            stats.saw_backdrop as usize,
            stats.configurations + stats.factories - 2,
            stats.drops
        );
        Ok(())
    }

    fn write_image_fixture() -> io::Result<()> {
        let path =
            std::env::temp_dir().join(format!("vitreo-backend-contract-{}.bmp", std::process::id()));
        let mut bmp = vec![0u8; 70];
        bmp[0..2].copy_from_slice(b"BM");
        bmp[2..6].copy_from_slice(&70u32.to_le_bytes());
        bmp[10..14].copy_from_slice(&54u32.to_le_bytes());
        bmp[14..18].copy_from_slice(&40u32.to_le_bytes());
        bmp[18..22].copy_from_slice(&2i32.to_le_bytes());
        bmp[22..26].copy_from_slice(&2i32.to_le_bytes());
        bmp[26..28].copy_from_slice(&1u16.to_le_bytes());
        bmp[28..30].copy_from_slice(&24u16.to_le_bytes());
        bmp[54..].copy_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0, 255, 0, 0, 255, 0, 255, 255, 0]);
        fs::write(&path, bmp)?;
        let _ = IMAGE_PATH.set(path);
        Ok(())
    }
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
fn main() -> std::io::Result<()> {
    let mode = std::env::args().find(|arg| arg == "--wgpu" || (cfg!(windows) && arg == "--d3d11"));
    demo::run(mode.as_deref())
}
