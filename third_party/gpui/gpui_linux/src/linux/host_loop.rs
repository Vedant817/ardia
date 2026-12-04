use std::{os::fd::RawFd, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FdInterest {
    pub readable: bool,
    pub writable: bool,
}

impl FdInterest {
    pub const READABLE: Self = Self {
        readable: true,
        writable: false,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HostWatch(pub u64);

pub trait HostLoop {
    fn watch_fd(
        &self,
        fd: RawFd,
        interest: FdInterest,
        callback: Box<dyn FnMut()>,
    ) -> anyhow::Result<HostWatch>;

    fn unwatch(&self, watch: HostWatch);

    fn post_task(&self, delay: Duration, task: Box<dyn FnOnce()>);

    fn request_quit(&self);

    fn wayland_display(&self) -> Option<std::ptr::NonNull<std::ffi::c_void>> {
        None
    }

    fn set_display_dispatch(&self, _dispatch: Option<Box<dyn FnMut()>>) {}

    fn set_native_keyboard(&self, _window: u64, _view: Option<u64>) {}
}

pub const ATTACHED_NEEDS_X11: &str =
    "attached mode needs X11 or a host Wayland display: set DISPLAY (XWayland works)";
