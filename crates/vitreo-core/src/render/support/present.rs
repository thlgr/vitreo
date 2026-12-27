// Runs frame work and the present call on a dedicated thread.
use std::cell::RefCell;
use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

#[cfg(windows)]
use win32::Idle;
#[cfg(windows)]
pub use win32::in_move_size_loop;

/// Whether the window is in the system's move/size loop, which only Windows has.
#[cfg(not(windows))]
pub fn in_move_size_loop() -> bool {
    false
}

// `wait` pumps sent messages after QUIET_MS because Present1 may synchronously send messages to the HWND.
#[cfg(windows)]
mod win32 {
    use std::ffi::c_void;
    use std::ptr::null;

    const INFINITE: u32 = u32::MAX;
    // Wait quietly before pumping sent messages so short frames never re-enter WndProc.
    const QUIET_MS: u32 = 100;
    const WAIT_OBJECT_0: u32 = 0;
    const QS_SENDMESSAGE: u32 = 0x0040;
    const MWMO_INPUTAVAILABLE: u32 = 0x0004;
    const PM_NOREMOVE: u32 = 0x0000;
    const PM_QS_SENDMESSAGE: u32 = QS_SENDMESSAGE << 16;
    pub(super) const GUI_INMOVESIZE: u32 = 0x2;

    #[repr(C)]
    #[allow(dead_code)]
    pub(super) struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[allow(dead_code)]
    pub(super) struct Msg {
        pub(super) hwnd: isize,
        pub(super) message: u32,
        pub(super) wparam: usize,
        pub(super) lparam: isize,
        pub(super) time: u32,
        pub(super) pt: Point,
        pub(super) private: u32,
    }

    #[repr(C)]
    #[allow(dead_code)]
    pub(super) struct GuiThreadInfo {
        size: u32,
        pub(super) flags: u32,
        windows: [isize; 6],
        caret: [i32; 4],
    }

    impl GuiThreadInfo {
        pub(super) fn new() -> Self {
            Self { size: std::mem::size_of::<Self>() as u32, flags: 0, windows: [0; 6], caret: [0; 4] }
        }
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateEventW(attributes: *const c_void, manual: i32, initial: i32, name: *const u16) -> isize;
        fn SetEvent(handle: isize) -> i32;
        fn ResetEvent(handle: isize) -> i32;
        fn CloseHandle(handle: isize) -> i32;
        fn WaitForSingleObject(handle: isize, milliseconds: u32) -> u32;
        pub(super) fn GetCurrentThreadId() -> u32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn MsgWaitForMultipleObjectsEx(count: u32, handles: *const isize, milliseconds: u32, mask: u32, flags: u32) -> u32;
        pub(super) fn PeekMessageW(msg: *mut Msg, hwnd: isize, min: u32, max: u32, remove: u32) -> i32;
        pub(super) fn GetGUIThreadInfo(thread: u32, info: *mut GuiThreadInfo) -> i32;
    }

    // An event with manual reset, signaled while no job runs.
    pub(super) struct Idle(isize);

    impl Idle {
        pub(super) fn new() -> std::io::Result<Self> {
            let event = unsafe { CreateEventW(null(), 1, 1, null()) };
            if event == 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(Self(event))
        }

        #[inline]
        pub(super) fn set(&self) {
            unsafe { SetEvent(self.0) };
        }

        #[inline]
        pub(super) fn reset(&self) {
            unsafe { ResetEvent(self.0) };
        }

        pub(super) fn wait(&self, running: impl Fn() -> bool) {
            let handle = self.0;
            if running() {
                unsafe { WaitForSingleObject(handle, QUIET_MS) };
            }
            while running() {
                let woke = unsafe { MsgWaitForMultipleObjectsEx(1, &handle, INFINITE, QS_SENDMESSAGE, MWMO_INPUTAVAILABLE) };
                if woke == WAIT_OBJECT_0 + 1 {
                    let mut msg = std::mem::MaybeUninit::<Msg>::uninit();
                    unsafe { PeekMessageW(msg.as_mut_ptr(), 0, 0, 0, PM_NOREMOVE | PM_QS_SENDMESSAGE) };
                }
            }
        }
    }

    impl Drop for Idle {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    /// Move/size loop ticks don't retry on wake, so frames there must block instead of returning Pending.
    pub fn in_move_size_loop() -> bool {
        let mut info = GuiThreadInfo::new();
        // SAFETY: `info` is a GUITHREADINFO with its size set, borrowed for the call alone.
        let found = unsafe { GetGUIThreadInfo(GetCurrentThreadId(), &mut info) } != 0;
        found && info.flags & GUI_INMOVESIZE != 0
    }
}

pub trait Work: Send + 'static {
    type Item: Send + 'static;
    fn run(&mut self, item: Self::Item) -> bool;
    fn panicked(&mut self);
}

struct State<W: Work> {
    work: Option<Box<W>>,
    items: VecDeque<W::Item>,
    running: bool,
    failed: bool,
    // Set only while `running` and cleared under the same lock so wakes cannot be missed.
    notify: bool,
    stop: bool,
}

// Notified while no job runs.
#[cfg(not(windows))]
struct Idle(Condvar);

#[cfg(not(windows))]
impl Idle {
    fn new() -> std::io::Result<Self> {
        Ok(Self(Condvar::new()))
    }

    fn set(&self) {
        self.0.notify_all();
    }

    fn reset(&self) {}
}

struct Shared<W: Work> {
    state: Mutex<State<W>>,
    changed: Condvar,
    // Set whenever `running` turns false, under the lock. The UI thread waits on it, never on `changed`.
    idle: Idle,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl<W: Work> Shared<W> {
    fn lock(&self) -> MutexGuard<'_, State<W>> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct Presenter<W: Work> {
    shared: Arc<Shared<W>>,
    thread: RefCell<Option<JoinHandle<()>>>,
}

impl<W: Work> Presenter<W> {
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>, stack: usize) -> std::io::Result<Self> {
        let idle = Idle::new()?;
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                work: None,
                items: VecDeque::new(),
                running: false,
                failed: false,
                notify: false,
                stop: false,
            }),
            changed: Condvar::new(),
            idle,
            wake,
        });
        let worker = shared.clone();
        let thread = std::thread::Builder::new()
            .name("vitreo-present".into())
            .stack_size(stack)
            .spawn(move || run(&worker))?;
        Ok(Self { shared, thread: RefCell::new(Some(thread)) })
    }

    pub fn start(&self, work: Box<W>, items: impl IntoIterator<Item = W::Item>) {
        let mut state = self.shared.lock();
        debug_assert!(!state.running && state.work.is_none(), "a job is unsettled");
        state.work = Some(work);
        state.items.extend(items);
        self.go(state);
    }

    pub fn push(&self, item: W::Item) -> Result<(), W::Item> {
        let mut state = self.shared.lock();
        if !state.running && state.work.is_none() {
            return Err(item);
        }
        state.items.push_back(item);
        if !state.running {
            self.go(state);
        }
        Ok(())
    }

    fn go(&self, mut state: MutexGuard<'_, State<W>>) {
        if state.stop {
            let Some(mut work) = state.work.take() else { return };
            let items: Vec<W::Item> = state.items.drain(..).collect();
            drop(state);
            let mut ok = true;
            for item in items {
                ok &= work.run(item);
            }
            let mut state = self.shared.lock();
            state.failed |= !ok;
            state.work = Some(work);
            return;
        }
        self.shared.idle.reset();
        state.running = true;
        drop(state);
        self.shared.changed.notify_all();
    }

    pub fn busy(&self) -> bool {
        self.shared.lock().running
    }

    pub fn wake_when_idle(&self) -> bool {
        let mut state = self.shared.lock();
        state.notify |= state.running;
        state.running
    }

    pub fn failed(&self) -> bool {
        self.shared.lock().failed
    }

    /// Returns once no job runs.
    #[cfg(windows)]
    pub fn wait(&self) {
        self.shared.idle.wait(|| self.shared.lock().running);
    }

    /// Returns once no job runs.
    #[cfg(not(windows))]
    pub fn wait(&self) {
        let mut state = self.shared.lock();
        while state.running {
            state = self.shared.idle.0.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }

    pub fn take(&self) -> Option<Box<W>> {
        let mut state = self.shared.lock();
        if state.running {
            return None;
        }
        state.failed = false;
        state.work.take()
    }

    pub fn finish(&self) -> Option<Box<W>> {
        self.wait();
        self.take()
    }

    pub fn stop(&self) {
        self.wait();
        self.shared.lock().stop = true;
        self.shared.changed.notify_all();
        let thread = self.thread.borrow_mut().take();
        if let Some(thread) = thread {
            let _ = thread.join();
        }
    }
}

impl<W: Work> Drop for Presenter<W> {
    fn drop(&mut self) {
        self.stop();
    }
}

fn run<W: Work>(shared: &Shared<W>) {
    let mut state = shared.lock();
    loop {
        if state.running {
            let work = state.work.take();
            let next = match work {
                Some(work) => match state.items.pop_front() {
                    Some(item) => Some((work, item)),
                    None => {
                        state.work = Some(work);
                        None
                    }
                },
                None => None,
            };
            if let Some((mut work, item)) = next {
                drop(state);
                // Catch panics so the UI thread never deadlocks waiting and `work` is always returned there.
                let ok = match catch_unwind(AssertUnwindSafe(|| work.run(item))) {
                    Ok(ok) => ok,
                    Err(_) => {
                        let _ = catch_unwind(AssertUnwindSafe(|| work.panicked()));
                        false
                    }
                };
                state = shared.lock();
                state.work = Some(work);
                state.failed |= !ok;
                continue;
            }
            state.running = false;
            shared.idle.set();
            if std::mem::take(&mut state.notify) {
                drop(state);
                // A wake that panics must not end the thread: a later job would never run.
                let _ = catch_unwind(AssertUnwindSafe(|| (shared.wake)()));
                state = shared.lock();
                continue;
            }
        }
        if state.stop {
            return;
        }
        state = shared.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::thread::ThreadId;
    use std::time::{Duration, Instant};

    const STACK: usize = 1 << 20;

    #[derive(Default)]
    struct Log {
        ran: Vec<u32>,
        threads: Vec<ThreadId>,
        panics: u32,
    }

    type Step = Box<dyn FnOnce(&mut Log) -> bool + Send>;

    impl Work for Log {
        type Item = Step;

        fn run(&mut self, item: Step) -> bool {
            self.threads.push(std::thread::current().id());
            item(self)
        }

        fn panicked(&mut self) {
            self.panics += 1;
        }
    }

    fn log() -> Box<Log> {
        Box::default()
    }

    fn note(n: u32) -> Step {
        Box::new(move |log: &mut Log| {
            log.ran.push(n);
            true
        })
    }

    fn quiet() -> Presenter<Log> {
        Presenter::new(Arc::new(|| {}), STACK).unwrap()
    }

    fn woken() -> (Presenter<Log>, mpsc::Receiver<()>) {
        let (woke, wakes) = mpsc::channel();
        let woke = Mutex::new(woke);
        let wake = move || {
            let _ = woke.lock().unwrap_or_else(PoisonError::into_inner).send(());
        };
        (Presenter::new(Arc::new(wake), STACK).unwrap(), wakes)
    }

    fn held(n: u32, end: fn() -> bool) -> (mpsc::Sender<()>, Step) {
        let (release, hold) = mpsc::channel::<()>();
        let step: Step = Box::new(move |log: &mut Log| {
            let _ = hold.recv_timeout(Duration::from_secs(5));
            log.ran.push(n);
            end()
        });
        (release, step)
    }

    #[test]
    fn settles_at_once_with_nothing_running() {
        let presenter = quiet();
        let start = Instant::now();
        assert!(presenter.finish().is_none());
        presenter.wait();
        presenter.start(log(), [note(3)]);
        assert_eq!(presenter.finish().unwrap().ran, [3]);
        assert!(presenter.finish().is_none());
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn takes_the_work_back_once() {
        let presenter = quiet();
        presenter.start(log(), [note(7)]);
        presenter.wait();
        presenter.wait();
        assert_eq!(presenter.take().unwrap().ran, [7]);
        assert!(presenter.take().is_none());
        assert!(presenter.finish().is_none());
        assert!(presenter.push(note(8)).is_err());
    }

    #[test]
    fn runs_queued_items_in_order_one_at_a_time_off_the_caller() {
        let presenter = quiet();
        let active = Arc::new(AtomicUsize::new(0));
        let caller = std::thread::current().id();
        let step = |i: u32| -> Step {
            let active = active.clone();
            Box::new(move |log: &mut Log| {
                assert_eq!(active.fetch_add(1, Ordering::SeqCst), 0);
                if i % 16 == 0 {
                    std::thread::sleep(Duration::from_millis(2));
                }
                log.ran.push(i);
                active.fetch_sub(1, Ordering::SeqCst);
                true
            })
        };
        let mut work = log();
        for job in 0..4 {
            let first = job * 50;
            presenter.start(work, [step(first)]);
            for i in first + 1..first + 50 {
                assert!(presenter.push(step(i)).is_ok());
            }
            work = presenter.finish().unwrap();
            assert_eq!(work.ran, (0..first + 50).collect::<Vec<_>>());
        }
        assert_eq!(work.panics, 0);
        assert!(work.threads.iter().all(|thread| *thread != caller));
    }

    #[test]
    fn a_failed_item_shows_while_its_job_runs() {
        let presenter = quiet();
        let (release, held) = mpsc::channel::<()>();
        let steps: [Step; 2] = [
            Box::new(|_: &mut Log| false),
            Box::new(move |log: &mut Log| {
                let _ = held.recv_timeout(Duration::from_secs(5));
                log.ran.push(2);
                true
            }),
        ];
        presenter.start(log(), steps);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !presenter.failed() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(presenter.failed());
        assert!(presenter.busy());
        release.send(()).unwrap();
        assert_eq!(presenter.finish().unwrap().ran, [2]);
        assert!(!presenter.failed());
    }

    #[test]
    fn stop_runs_the_items_queued_behind_the_job_in_flight() {
        let presenter = quiet();
        let slow: Step = Box::new(|log: &mut Log| {
            std::thread::sleep(Duration::from_millis(30));
            log.ran.push(1);
            true
        });
        presenter.start(log(), [slow]);
        assert!(presenter.push(note(2)).is_ok());
        assert!(presenter.push(note(3)).is_ok());
        presenter.stop();
        assert!(presenter.thread.borrow().is_none());
        presenter.wait();
        presenter.stop();
        let work = presenter.take().unwrap();
        assert_eq!(work.ran, [1, 2, 3]);
        let caller = std::thread::current().id();
        presenter.start(work, [note(4)]);
        assert!(presenter.push(note(5)).is_ok());
        let work = presenter.finish().unwrap();
        assert_eq!(work.ran, [1, 2, 3, 4, 5]);
        assert_eq!(work.threads[3..], [caller, caller]);
    }

    #[test]
    fn a_job_that_panics_settles() {
        let presenter = quiet();
        let steps: [Step; 3] = [
            note(1),
            Box::new(|_: &mut Log| -> bool { panic!("frame job panicked on purpose") }),
            note(3),
        ];
        presenter.start(log(), steps);
        presenter.wait();
        assert!(presenter.failed());
        let work = presenter.take().unwrap();
        assert_eq!(work.ran, [1, 3]);
        assert_eq!(work.panics, 1);
        presenter.start(work, [note(4)]);
        let work = presenter.finish().unwrap();
        assert_eq!(work.ran, [1, 3, 4]);
        assert_eq!(work.panics, 1);
    }

    #[test]
    fn wakes_a_caller_once_the_job_it_asked_about_ends() {
        let (presenter, wakes) = woken();
        let ends: [fn() -> bool; 3] = [|| true, || false, || -> bool { panic!("frame job panicked on purpose") }];
        let mut work = log();
        for (n, end) in (0..).zip(ends) {
            let (release, step) = held(n, end);
            presenter.start(work, [step]);
            assert!(presenter.wake_when_idle());
            assert!(presenter.wake_when_idle());
            assert!(wakes.try_recv().is_err());
            release.send(()).unwrap();
            assert_eq!(wakes.recv_timeout(Duration::from_secs(5)), Ok(()));
            assert!(!presenter.busy());
            assert_eq!(presenter.failed(), n > 0);
            work = presenter.take().unwrap();
            assert!(!presenter.wake_when_idle());
        }
        assert_eq!(work.ran, [0, 1, 2]);
        assert_eq!(work.panics, 1);
        assert!(wakes.recv_timeout(Duration::from_millis(50)).is_err());
    }

    #[test]
    fn stop_wakes_a_caller_waiting_for_the_job_in_flight() {
        let (presenter, wakes) = woken();
        let (release, step) = held(1, || true);
        presenter.start(log(), [step]);
        assert!(presenter.push(note(2)).is_ok());
        assert!(presenter.wake_when_idle());
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            release.send(()).unwrap();
        });
        presenter.stop();
        releaser.join().unwrap();
        assert_eq!(wakes.try_recv(), Ok(()));
        let work = presenter.take().unwrap();
        assert_eq!(work.ran, [1, 2]);
        presenter.start(work, [note(3)]);
        assert!(!presenter.wake_when_idle());
        assert_eq!(presenter.take().unwrap().ran, [1, 2, 3]);
        assert!(wakes.recv_timeout(Duration::from_millis(50)).is_err());
    }

    #[test]
    fn no_wake_is_lost_when_the_job_ends_as_the_caller_asks() {
        let (presenter, wakes) = woken();
        let mut work = log();
        for i in 0..1000 {
            presenter.start(work, [note(i)]);
            if presenter.wake_when_idle() {
                assert_eq!(wakes.recv_timeout(Duration::from_secs(5)), Ok(()), "a wake was lost");
            }
            work = presenter.finish().unwrap();
        }
        assert_eq!(work.ran.len(), 1000);
        assert!(wakes.recv_timeout(Duration::from_millis(50)).is_err());
    }

    #[cfg(windows)]
    mod messages {
        use super::super::win32::{GetCurrentThreadId, GetGUIThreadInfo, GuiThreadInfo, Msg, PeekMessageW, GUI_INMOVESIZE};
        use super::*;
        use std::ffi::c_void;
        use std::ptr::{null, null_mut};

        const HWND_MESSAGE: isize = -3;
        const WM_NULL: u32 = 0;
        const WM_USER: u32 = 0x0400;
        const SMTO_NORMAL: u32 = 0;
        const PM_REMOVE: u32 = 1;

        #[link(name = "user32")]
        unsafe extern "system" {
            fn CreateWindowExW(
                ex_style: u32, class: *const u16, name: *const u16, style: u32,
                x: i32, y: i32, w: i32, h: i32,
                parent: isize, menu: isize, instance: isize, param: *mut c_void,
            ) -> isize;
            fn DestroyWindow(hwnd: isize) -> i32;
            fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
            fn SendMessageTimeoutW(
                hwnd: isize, msg: u32, wparam: usize, lparam: isize, flags: u32, timeout: u32, result: *mut usize,
            ) -> isize;
            fn IsGUIThread(convert: i32) -> i32;
        }

        #[test]
        fn wait_handles_messages_sent_from_the_job() {
            let class: Vec<u16> = "STATIC".encode_utf16().chain([0]).collect();
            let hwnd = unsafe {
                CreateWindowExW(0, class.as_ptr(), null(), 0, 0, 0, 0, 0, HWND_MESSAGE, 0, 0, null_mut())
            };
            assert_ne!(hwnd, 0);
            assert_ne!(unsafe { PostMessageW(hwnd, WM_USER + 1, 5, 0) }, 0);
            let presenter = quiet();
            let send: Step = Box::new(move |log: &mut Log| {
                let mut result = 0;
                let sent = unsafe { SendMessageTimeoutW(hwnd, WM_NULL, 0, 0, SMTO_NORMAL, 5_000, &mut result) };
                log.ran.push(u32::from(sent != 0));
                true
            });
            presenter.start(log(), [send]);
            assert_eq!(presenter.finish().unwrap().ran, [1]);
            let mut msg = std::mem::MaybeUninit::<Msg>::uninit();
            let found = unsafe { PeekMessageW(msg.as_mut_ptr(), hwnd, WM_USER + 1, WM_USER + 1, PM_REMOVE) };
            assert_ne!(found, 0);
            assert_eq!(unsafe { msg.assume_init() }.wparam, 5);
            unsafe { DestroyWindow(hwnd) };
        }

        // Verifies GuiThreadInfo size matches user32 expectations so in_move_size_loop() won't silently fail.
        #[test]
        fn the_move_size_query_is_answered_outside_the_loop() {
            assert_ne!(unsafe { IsGUIThread(1) }, 0);
            let mut info = GuiThreadInfo::new();
            assert_ne!(unsafe { GetGUIThreadInfo(GetCurrentThreadId(), &mut info) }, 0);
            assert_eq!(info.flags & GUI_INMOVESIZE, 0);
            assert!(!in_move_size_loop());
        }
    }
}
