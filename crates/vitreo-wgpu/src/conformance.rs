use super::backend::WgpuBackend;
use vitreo_conformance::Offscreen;
use vitreo_core::render::{Backend, Error, Size};

struct Hidden(WgpuBackend);

impl Offscreen for Hidden {
    fn backend(&mut self) -> &mut dyn Backend {
        &mut self.0
    }

    fn read(&mut self) -> Vec<[u8; 4]> {
        self.0.read().expect("read the scene")
    }
}

pub(crate) fn offscreen() -> Option<WgpuBackend> {
    match WgpuBackend::offscreen() {
        Ok(backend) => Some(backend),
        Err(Error::Driver { operation: "wgpu adapter", .. }) => {
            println!("skipped: there is no wgpu adapter");
            None
        }
        Err(error) => panic!("open the backend: {error}"),
    }
}

fn make(_: Size) -> Box<dyn Offscreen> {
    Box::new(Hidden(offscreen().expect("an adapter")))
}

#[test]
fn the_backend_draws_what_the_contract_says() {
    if offscreen().is_some() {
        vitreo_conformance::run(make);
    }
}
