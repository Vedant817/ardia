use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::mem::offset_of;
use std::os::fd::RawFd;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::NonNull;
use std::rc::Rc;
use std::time::Duration;

use ardia_engine::engine_api::{
    ARDIA_ENGINE_FD_READABLE, ARDIA_ENGINE_FD_WRITABLE, ARDIA_ENGINE_OK,
    ARDIA_ENGINE_SURFACE_WAYLAND, ARDIA_ENGINE_SURFACE_X11, ArdiaEngineApi, ArdiaEngineDisplay,
    HostCallFn, PostTaskFn, SetDisplayDispatchFn, UnwatchFdFn, WatchFdFn,
};
use gpui_platform::{ATTACHED_NEEDS_X11, FdInterest, HostLoop, HostWatch};

type Task = Box<dyn FnOnce()>;
type Ready = Box<dyn FnMut()>;

struct Watch {
    engine_watch: u64,
    ready: Option<Ready>,
}

#[derive(Default)]
struct Registry {
    next: u64,
    tasks: HashMap<u64, Task>,
    watches: HashMap<u64, Watch>,
}

impl Registry {
    fn mint(&mut self) -> u64 {
        self.next += 1;
        self.next
    }
}

thread_local! {
    static REGISTRY: RefCell<Registry> = RefCell::new(Registry::default());
    static DISPLAY_DISPATCH: RefCell<Option<Box<dyn FnMut()>>> = RefCell::new(None);
}

unsafe extern "C" fn run_display_dispatch(_context: *mut c_void) {
    let taken = DISPLAY_DISPATCH.with(|slot| slot.try_borrow_mut().ok()?.take());
    let Some(mut dispatch) = taken else {
        return;
    };
    if catch_unwind(AssertUnwindSafe(&mut dispatch)).is_err() {
        log::error!("a GPUI Wayland dispatch panicked on the engine's loop");
    }
    DISPLAY_DISPATCH.with(|slot| {
        if let Ok(mut slot) = slot.try_borrow_mut()
            && slot.is_none()
        {
            *slot = Some(dispatch);
        }
    });
}

unsafe extern "C" fn ignore_reply(_context: *mut c_void, _json: *const c_char) {}

fn context(id: u64) -> *mut c_void {
    id as usize as *mut c_void
}

fn id_of(context: *mut c_void) -> u64 {
    context as usize as u64
}

unsafe extern "C" fn run_task(context: *mut c_void) {
    let id = id_of(context);
    let task = REGISTRY.with(|registry| {
        registry
            .try_borrow_mut()
            .ok()
            .and_then(|mut registry| registry.tasks.remove(&id))
    });
    if let Some(task) = task
        && catch_unwind(AssertUnwindSafe(task)).is_err()
    {
        log::error!("a GPUI task panicked on the engine's loop");
    }
}

unsafe extern "C" fn fd_ready(context: *mut c_void, _fd: i32, _ready: u32) {
    let id = id_of(context);
    let taken = REGISTRY.with(|registry| {
        registry
            .try_borrow_mut()
            .ok()
            .and_then(|mut registry| registry.watches.get_mut(&id)?.ready.take())
    });
    let Some(mut ready) = taken else {
        return;
    };
    if catch_unwind(AssertUnwindSafe(&mut ready)).is_err() {
        log::error!("a GPUI fd callback panicked on the engine's loop");
    }
    REGISTRY.with(|registry| {
        if let Ok(mut registry) = registry.try_borrow_mut()
            && let Some(watch) = registry.watches.get_mut(&id)
            && watch.ready.is_none()
        {
            watch.ready = Some(ready);
        }
    });
}

fn interest_bits(interest: FdInterest) -> u32 {
    let mut bits = 0;
    if interest.readable {
        bits |= ARDIA_ENGINE_FD_READABLE;
    }
    if interest.writable {
        bits |= ARDIA_ENGINE_FD_WRITABLE;
    }
    bits
}

fn check_display(table: &ArdiaEngineApi) -> anyhow::Result<Option<NonNull<c_void>>> {
    let Some(display) = table.display else {
        return Ok(None);
    };
    let display = unsafe { display() };
    if display.is_null() {
        return Ok(None);
    }
    let size = unsafe { display.cast::<u32>().read() } as usize;
    if size < offset_of!(ArdiaEngineDisplay, name) {
        return Ok(None);
    }
    let kind = unsafe { (*display).kind };
    if kind == ARDIA_ENGINE_SURFACE_WAYLAND {
        let native = table.wayland_display().and_then(NonNull::new);
        anyhow::ensure!(
            native.is_some() && table.set_display_dispatch.is_some(),
            "the engine runs on Wayland without sharing its display, and {ATTACHED_NEEDS_X11}"
        );
        return Ok(native);
    }
    if kind != ARDIA_ENGINE_SURFACE_X11 || size < offset_of!(ArdiaEngineDisplay, native_display) {
        return Ok(None);
    }
    let name = unsafe { (*display).name };
    if name.is_null() {
        return Ok(None);
    }
    let engine = unsafe { CStr::from_ptr(name) }.to_string_lossy();
    let ours = std::env::var("DISPLAY").unwrap_or_default();
    anyhow::ensure!(
        engine.is_empty() || engine == ours,
        "the engine draws on X display {engine:?} but the app would open {ours:?}"
    );
    Ok(None)
}

pub struct TableLoop {
    post_task: PostTaskFn,
    watch_fd: WatchFdFn,
    unwatch_fd: UnwatchFdFn,
    wayland_display: Option<NonNull<c_void>>,
    set_display_dispatch: Option<SetDisplayDispatchFn>,
    host_call: Option<HostCallFn>,
    stopped: Cell<bool>,
}

impl TableLoop {
    pub fn from_table(table: &ArdiaEngineApi) -> anyhow::Result<Rc<Self>> {
        let (Some(post_task), Some(watch_fd), Some(unwatch_fd)) =
            (table.post_task, table.watch_fd, table.unwatch_fd)
        else {
            anyhow::bail!(
                "this engine (API version {}) can't run the app's tasks on its loop: it has no postTask, watchFd or unwatchFd",
                table.version
            );
        };
        let wayland_display = check_display(table)?;
        Ok(Rc::new(Self {
            post_task,
            watch_fd,
            unwatch_fd,
            wayland_display,
            set_display_dispatch: table.set_display_dispatch,
            host_call: table.host_call,
            stopped: Cell::new(false),
        }))
    }

    pub fn stop(&self) {
        if self.stopped.replace(true) {
            return;
        }
        if let Some(set_display_dispatch) = self.set_display_dispatch
            && self.wayland_display.is_some()
        {
            unsafe { set_display_dispatch(None, std::ptr::null_mut()) };
        }
        let dispatch = DISPLAY_DISPATCH.with(|slot| slot.try_borrow_mut().ok()?.take());
        drop(dispatch);
        let (watches, tasks) = REGISTRY.with_borrow_mut(|registry| {
            (
                std::mem::take(&mut registry.watches),
                std::mem::take(&mut registry.tasks),
            )
        });
        for watch in watches.values() {
            unsafe { (self.unwatch_fd)(watch.engine_watch) };
        }
        drop(watches);
        drop(tasks);
    }
}

impl HostLoop for TableLoop {
    fn watch_fd(
        &self,
        fd: RawFd,
        interest: FdInterest,
        callback: Box<dyn FnMut()>,
    ) -> anyhow::Result<HostWatch> {
        anyhow::ensure!(!self.stopped.get(), "the engine is stopping");
        let id = REGISTRY.with_borrow_mut(|registry| {
            let id = registry.mint();
            registry.watches.insert(
                id,
                Watch {
                    engine_watch: 0,
                    ready: Some(callback),
                },
            );
            id
        });
        let engine_watch =
            unsafe { (self.watch_fd)(fd, interest_bits(interest), fd_ready, context(id)) };
        if engine_watch == 0 {
            let refused = REGISTRY.with_borrow_mut(|registry| registry.watches.remove(&id));
            drop(refused);
            anyhow::bail!("the engine wouldn't watch fd {fd}");
        }
        REGISTRY.with_borrow_mut(|registry| {
            if let Some(watch) = registry.watches.get_mut(&id) {
                watch.engine_watch = engine_watch;
            }
        });
        Ok(HostWatch(id))
    }

    fn unwatch(&self, watch: HostWatch) {
        let removed = REGISTRY.with_borrow_mut(|registry| registry.watches.remove(&watch.0));
        if let Some(removed) = removed {
            if !self.stopped.get() && removed.engine_watch != 0 {
                unsafe { (self.unwatch_fd)(removed.engine_watch) };
            }
            drop(removed);
        }
    }

    fn post_task(&self, delay: Duration, task: Box<dyn FnOnce()>) {
        if self.stopped.get() {
            drop(task);
            return;
        }
        let id = REGISTRY.with_borrow_mut(|registry| {
            let id = registry.mint();
            registry.tasks.insert(id, task);
            id
        });
        let micros = u64::try_from(delay.as_micros()).unwrap_or(u64::MAX);
        let status = unsafe { (self.post_task)(micros, run_task, context(id)) };
        if status != ARDIA_ENGINE_OK {
            let refused = REGISTRY.with_borrow_mut(|registry| registry.tasks.remove(&id));
            drop(refused);
        }
    }

    fn request_quit(&self) {
        ardia_app::hosted_desktop::request_quit();
    }

    fn wayland_display(&self) -> Option<NonNull<c_void>> {
        self.wayland_display
    }

    fn set_display_dispatch(&self, dispatch: Option<Box<dyn FnMut()>>) {
        let Some(set_display_dispatch) = self.set_display_dispatch else {
            return;
        };
        if self.stopped.get() || self.wayland_display.is_none() {
            return;
        }
        let install = dispatch.is_some();
        let previous = DISPLAY_DISPATCH.with(|slot| {
            slot.try_borrow_mut()
                .ok()
                .map(|mut slot| std::mem::replace(&mut *slot, dispatch))
        });
        drop(previous);
        let callback = install.then_some(run_display_dispatch as unsafe extern "C" fn(*mut c_void));
        unsafe { set_display_dispatch(callback, std::ptr::null_mut()) };
    }

    fn set_native_keyboard(&self, window: u64, view: Option<u64>) {
        let Some(host_call) = self.host_call else {
            return;
        };
        if self.stopped.get() || window == 0 {
            return;
        }
        let args = match view {
            Some(view) => format!("{{\"view\":\"{view}\"}}"),
            None => "{\"view\":null}".to_owned(),
        };
        let (Ok(verb), Ok(args)) = (CString::new("keyboard.native"), CString::new(args)) else {
            return;
        };
        unsafe {
            host_call(
                verb.as_ptr(),
                args.as_ptr(),
                window,
                ignore_reply,
                std::ptr::null_mut(),
            )
        };
    }
}
