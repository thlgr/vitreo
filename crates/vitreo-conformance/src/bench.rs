use crate::{Make, Offscreen};
use std::time::{Duration, Instant};
use vitreo_core::render::{
    Acquire, Backend, Batch, Color, Config, Contents, Draw, Error, Filter, Format, Id, LcdParams, Load, Op, Pass,
    Pixels, PresentMode, Rect, Resource, Size, Span, Status, Step, Target, Usage,
};

pub const WINDOW: u64 = 7;
pub const GENERATION: u64 = 3;
const PATIENCE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    Submit,
    Batch,
}

#[derive(Clone, Copy)]
pub enum Work<'a> {
    Pass(Pass<'a>),
    Scroll(Pixels, i32),
}

pub struct Bench {
    offscreen: Box<dyn Offscreen>,
    way: Way,
    size: Size,
    slot: u64,
    acquired: bool,
    batch: Batch,
    shots: Vec<Shot>,
}

/// Runs `case` in an acquired frame of a new backend, once for each way of submitting. What the
/// two runs read with `Bench::shot` has to be the same.
pub fn twice(make: Make, size: Size, case: impl Fn(&mut Bench)) {
    let [lent, handed] = [Way::Submit, Way::Batch].map(|way| {
        let mut bench = Bench::new(make, size, way);
        assert_eq!(bench.acquire(), Contents::Unknown, "the first frame of a backend has nothing to keep");
        case(&mut bench);
        std::mem::take(&mut bench.shots)
    });
    assert_eq!(lent.len(), handed.len());
    for (index, (lent, handed)) in lent.iter().zip(&handed).enumerate() {
        handed.same(&format!("reading {index}, against `submit`"), 0, lent);
    }
}

impl Bench {
    fn new(make: Make, size: Size, way: Way) -> Self {
        let mut bench = Self {
            offscreen: make(size),
            way,
            size,
            slot: 0,
            acquired: false,
            batch: Batch::default(),
            shots: Vec::new(),
        };
        bench.configure(size);
        bench
    }

    pub fn configure(&mut self, size: Size) {
        let config = Config { size, mode: PresentMode::Vsync, background: 0xffffff, live_resize: false };
        self.backend().configure(&config).expect("configure");
        self.size = size;
    }

    pub fn backend(&mut self) -> &mut dyn Backend {
        self.offscreen.backend()
    }

    pub fn acquire(&mut self) -> Contents {
        self.acquire_within(PATIENCE).expect("the backend gave no frame in 5 s")
    }

    /// `None` when the frame stays pending, as the one of a window nobody sees may.
    pub fn acquire_within(&mut self, patience: Duration) -> Option<Contents> {
        let start = Instant::now();
        loop {
            match self.backend().acquire().expect("acquire") {
                Acquire::Ready(contents) => {
                    self.acquired = true;
                    return Some(contents);
                }
                Acquire::Pending if start.elapsed() > patience => return None,
                Acquire::Pending => std::thread::sleep(Duration::from_millis(1)),
            }
        }
    }

    pub fn present(&mut self, damage: &[Pixels]) {
        self.acquired = false;
        self.backend().present(damage).expect("present");
    }

    pub fn abort(&mut self) {
        self.acquired = false;
        self.backend().abort();
    }

    pub fn whole(&self) -> Pixels {
        Pixels { x: 0, y: 0, w: self.size[0], h: self.size[1] }
    }

    pub fn id(&mut self) -> Id {
        self.slot += 1;
        Id::from_parts(WINDOW, GENERATION, self.slot)
    }

    pub fn resource(&mut self, op: Resource<'_>) -> Status {
        self.backend().resource(op)
    }

    pub fn create(&mut self, size: Size, format: Format, usage: Usage) -> Id {
        let id = self.id();
        self.resource(Resource::Create { id, size, format, usage }).expect("create a texture");
        id
    }

    pub fn write(&mut self, id: Id, region: Pixels, stride: usize, bytes: &[u8]) {
        self.resource(Resource::Write { id, region, stride, bytes }).expect("write a texture");
    }

    pub fn destroy(&mut self, id: Id) {
        self.resource(Resource::Destroy(id)).expect("destroy a texture");
    }

    pub fn color_format(&mut self, usage: Usage) -> Format {
        [Format::Bgra8, Format::Rgba8]
            .into_iter()
            .find(|&format| self.backend().accepts(format, usage))
            .expect("a backend takes at least one color format")
    }

    pub fn picture(&mut self, size: Size, color: impl Fn(i32, i32) -> Color) -> Id {
        let format = self.color_format(Usage::Sampled);
        let id = self.create(size, format, Usage::Sampled);
        let region = Pixels { x: 0, y: 0, w: size[0], h: size[1] };
        self.write(id, region, size[0] as usize * 4, &bytes(format, size, color));
        id
    }

    /// A page of coverage, or `None` when the backend takes no `Mask8`.
    pub fn mask(&mut self, size: Size, coverage: impl Fn(i32, i32) -> u8) -> Option<Id> {
        if !self.backend().accepts(Format::Mask8, Usage::Sampled) {
            return None;
        }
        let id = self.create(size, Format::Mask8, Usage::Sampled);
        let region = Pixels { x: 0, y: 0, w: size[0], h: size[1] };
        self.write(id, region, size[0] as usize, &each(size, coverage));
        Some(id)
    }

    /// A texture to draw into. Its first pass has to clear all of it.
    pub fn layer(&mut self, size: Size) -> Id {
        let format = self.color_format(Usage::RenderAndSample);
        self.create(size, format, Usage::RenderAndSample)
    }

    /// Does all of `works` and returns the sources of the scrolls that were not made.
    pub fn run(&mut self, works: &[Work<'_>]) -> Result<Vec<Pixels>, Error> {
        let mut unscrolled = Vec::new();
        let backend = self.offscreen.backend();
        if self.way == Way::Submit {
            for work in works {
                match *work {
                    Work::Pass(pass) => backend.submit(pass)?,
                    Work::Scroll(source, dy) => {
                        if !backend.try_scroll(source, dy)? {
                            unscrolled.push(source);
                        }
                    }
                }
            }
            return Ok(unscrolled);
        }
        hand(&mut self.batch, works);
        let given = self.batch.clone();
        let status = backend.submit_batch(&mut self.batch, &mut unscrolled);
        if status.is_err() {
            assert_eq!(self.batch, given, "a refused batch is left as it was given");
        }
        status.map(|()| unscrolled)
    }

    pub fn paint_in(&mut self, load: Load, damage: &[Pixels], draws: &[Draw<'_>]) {
        let pass = Pass { target: Target::Scene, origin: [0, 0], load, damage, draws };
        self.run(&[Work::Pass(pass)]).expect("a pass on the scene");
    }

    pub fn paint(&mut self, load: Load, draws: &[Draw<'_>]) {
        let whole = [self.whole()];
        self.paint_in(load, &whole, draws);
    }

    pub fn paint_layer(&mut self, id: Id, size: Size, origin: [i32; 2], load: Load, draws: &[Draw<'_>]) {
        let damage = [Pixels { x: 0, y: 0, w: size[0], h: size[1] }];
        let pass = Pass { target: Target::Texture(id), origin, load, damage: &damage, draws };
        self.run(&[Work::Pass(pass)]).expect("a pass on a layer");
    }

    /// Reads the scene, without comparing it between the two ways of submitting.
    pub fn look(&mut self) -> Shot {
        assert!(self.acquired, "the scene is read within a frame");
        let pixels = self.offscreen.read();
        assert_eq!(pixels.len(), self.size[0] as usize * self.size[1] as usize, "the size of the scene read");
        Shot { size: self.size, pixels, way: self.way }
    }

    pub fn shot(&mut self) -> Shot {
        let shot = self.look();
        self.shots.push(shot.clone());
        shot
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        if self.acquired {
            self.offscreen.backend().abort();
        }
    }
}

#[derive(Clone)]
pub struct Shot {
    size: Size,
    pixels: Vec<Color>,
    way: Way,
}

impl Shot {
    pub fn at(&self, x: i32, y: i32) -> Color {
        self.pixels[y as usize * self.size[0] as usize + x as usize]
    }

    /// Compares the pixels for which `color` gives one.
    #[track_caller]
    pub fn check(&self, what: &str, tolerance: u8, color: impl Fn(i32, i32) -> Option<Color>) {
        let mut first = None;
        let mut wrong = 0;
        for y in 0..self.size[1] as i32 {
            for x in 0..self.size[0] as i32 {
                let (found, Some(expected)) = (self.at(x, y), color(x, y)) else { continue };
                if found.iter().zip(expected).any(|(found, expected)| found.abs_diff(expected) > tolerance) {
                    first.get_or_insert((x, y, expected, found));
                    wrong += 1;
                }
            }
        }
        if let Some((x, y, expected, found)) = first {
            let way = match self.way {
                Way::Submit => "submit",
                Way::Batch => "submit_batch",
            };
            panic!(
                "{what}: pixel ({x}, {y}) should be {expected:?} within {tolerance} and is {found:?}, \
                 one of {wrong} wrong pixels, given through `{way}`"
            );
        }
    }

    #[track_caller]
    pub fn expect(&self, what: &str, tolerance: u8, color: impl Fn(i32, i32) -> Color) {
        self.check(what, tolerance, |x, y| Some(color(x, y)));
    }

    #[track_caller]
    pub fn same(&self, what: &str, tolerance: u8, other: &Shot) {
        assert_eq!(self.size, other.size, "{what}: the size of the scene");
        self.expect(what, tolerance, |x, y| other.at(x, y));
    }
}

fn each<T>(size: Size, value: impl Fn(i32, i32) -> T) -> Vec<T> {
    let mut all = Vec::with_capacity(size[0] as usize * size[1] as usize);
    for y in 0..size[1] as i32 {
        for x in 0..size[0] as i32 {
            all.push(value(x, y));
        }
    }
    all
}

/// Tightly packed rows of a color format.
pub fn bytes(format: Format, size: Size, color: impl Fn(i32, i32) -> Color) -> Vec<u8> {
    each(size, |x, y| {
        let [r, g, b, a] = color(x, y);
        if format == Format::Bgra8 { [b, g, r, a] } else { [r, g, b, a] }
    })
    .concat()
}

/// All of a texture, texel to pixel.
pub fn place(id: Id, size: Size, at: [i32; 2]) -> Draw<'static> {
    Draw::Image {
        id,
        src: Pixels { x: 0, y: 0, w: size[0], h: size[1] },
        dst: Rect { x: at[0] as f32, y: at[1] as f32, w: size[0] as f32, h: size[1] as f32 },
        filter: Filter::Linear,
        opacity: 1.0,
        tint: None,
        invert: 0.0,
    }
}

fn append<T: Copy>(all: &mut Vec<T>, more: &[T]) -> Span {
    let start = all.len() as u32;
    all.extend_from_slice(more);
    Span { start, len: more.len() as u32 }
}

fn hand(batch: &mut Batch, works: &[Work<'_>]) {
    batch.clear();
    batch.lcd = LcdParams::default();
    let mut params = None;
    for work in works {
        let step = match *work {
            Work::Scroll(source, dy) => Step::Scroll { source, dy },
            Work::Pass(Pass { target, origin, load, damage, draws }) => {
                let damage = append(&mut batch.damage, damage);
                let start = batch.ops.len() as u32;
                for draw in draws {
                    let op = op(batch, draw, &mut params);
                    batch.ops.push(op);
                }
                Step::Pass { target, origin, load, damage, draws: Span { start, len: draws.len() as u32 } }
            }
        };
        batch.steps.push(step);
    }
}

fn op(batch: &mut Batch, draw: &Draw<'_>, params: &mut Option<LcdParams>) -> Op {
    match *draw {
        Draw::Fill { rect, radius, color } => Op::Fill { rect, radius, color },
        Draw::Stroke { rect, radius, width, color } => Op::Stroke { rect, radius, width, color },
        Draw::Wedge { rect, start_rad, end_rad, color } => Op::Wedge { rect, start_rad, end_rad, color },
        Draw::Radial { rect, area, radius, stops } => {
            Op::Radial { rect, area, radius, stops: append(&mut batch.stops, stops) }
        }
        Draw::Text { glyphs, color, lcd } => {
            if let Some(lcd) = lcd {
                assert_eq!(*params.get_or_insert(*lcd), *lcd, "a batch has one set of LCD parameters");
                batch.lcd = *lcd;
            }
            Op::Text { glyphs: append(&mut batch.glyphs, glyphs), color, lcd: lcd.is_some() }
        }
        Draw::Image { id, src, dst, filter, opacity, tint, invert } => {
            Op::Image { id, src, dst, filter, opacity, tint, invert }
        }
        Draw::Shadow { rect, radius, offset, blur, spread, inset, color } => {
            Op::Shadow { rect, radius, offset, blur, spread, inset, color }
        }
        Draw::Backdrop { rect, radius, blur } => Op::Backdrop { rect, radius, blur },
        Draw::PushClip { rect, radius } => Op::PushClip { rect, radius },
        Draw::PopClip => Op::PopClip,
    }
}
