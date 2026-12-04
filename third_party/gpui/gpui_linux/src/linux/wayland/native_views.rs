use std::{
    any::Any,
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::c_void,
    ptr::NonNull,
    rc::{Rc, Weak},
};

use gpui::{NativeViewId, PaintNativeView, Scene};
use gpui_util::ResultExt as _;
use wayland_backend::client::ObjectId;
use wayland_client::{
    Connection, Proxy, QueueHandle,
    protocol::{wl_subcompositor, wl_subsurface, wl_surface},
};

use crate::linux::{HostLoop, WaylandClientStatePtr};

const PARKED_POSITION: i32 = -1_000_000;

type FocusedCallback = Box<dyn FnMut(NativeViewId)>;

thread_local! {
    static OWNERS: RefCell<HashMap<usize, (Weak<WaylandNativeViews>, NativeViewId)>> =
        RefCell::default();
    static SHELLS: RefCell<HashMap<u64, WaylandShellSurfaces>> = RefCell::default();
    static HOST: RefCell<Option<Rc<dyn HostLoop>>> = RefCell::default();
}

pub(crate) fn set_attached_host(host: Option<Rc<dyn HostLoop>>) {
    HOST.with_borrow_mut(|slot| *slot = host);
}

pub(crate) fn attached_host() -> Option<Rc<dyn HostLoop>> {
    HOST.with_borrow(|slot| slot.clone())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WaylandShellSurfaces {
    pub surface: NonNull<c_void>,
    pub xdg_surface: NonNull<c_void>,
    pub toplevel: Option<NonNull<c_void>>,
}

pub fn wayland_shell_surfaces(surface: u64) -> Option<WaylandShellSurfaces> {
    SHELLS.with_borrow(|shells| shells.get(&surface).copied())
}

pub(crate) fn remember_shell(shell: WaylandShellSurfaces) {
    SHELLS.with_borrow_mut(|shells| {
        shells.insert(shell.surface.as_ptr() as usize as u64, shell);
    });
}

pub(crate) fn forget_shell(surface: NonNull<c_void>) {
    SHELLS.with_borrow_mut(|shells| {
        shells.remove(&(surface.as_ptr() as usize as u64));
    });
}

pub(crate) fn native_view_of_surface(
    surface: &ObjectId,
) -> Option<(Rc<WaylandNativeViews>, NativeViewId)> {
    let key = surface.as_ptr() as usize;
    OWNERS.with_borrow(|owners| {
        let (views, id) = owners.get(&key)?;
        Some((views.upgrade()?, *id))
    })
}

struct AttachedView {
    id: NativeViewId,
    key: usize,
    subsurface: Option<wl_subsurface::WlSubsurface>,
    position: Option<(i32, i32)>,
}

pub(crate) struct WaylandNativeViews {
    connection: Connection,
    parent: wl_surface::WlSurface,
    subcompositor: Option<wl_subcompositor::WlSubcompositor>,
    qh: QueueHandle<WaylandClientStatePtr>,
    host: Option<Rc<dyn HostLoop>>,
    views: RefCell<Vec<AttachedView>>,
    stacked: RefCell<Vec<NativeViewId>>,
    focused: Cell<Option<NativeViewId>>,
    focused_callback: Cell<Option<FocusedCallback>>,
    scale: Cell<f32>,
}

struct WaylandNativeViewAttachment {
    views: Weak<WaylandNativeViews>,
    id: NativeViewId,
}

impl Drop for WaylandNativeViewAttachment {
    fn drop(&mut self) {
        if let Some(views) = self.views.upgrade() {
            views.detach(self.id);
        }
    }
}

impl WaylandNativeViews {
    pub(crate) fn new(
        connection: Connection,
        parent: wl_surface::WlSurface,
        subcompositor: Option<wl_subcompositor::WlSubcompositor>,
        qh: QueueHandle<WaylandClientStatePtr>,
        host: Option<Rc<dyn HostLoop>>,
    ) -> Rc<Self> {
        Rc::new(Self {
            connection,
            parent,
            subcompositor,
            qh,
            host,
            views: RefCell::default(),
            stacked: RefCell::default(),
            focused: Cell::new(None),
            focused_callback: Cell::new(None),
            scale: Cell::new(1.0),
        })
    }

    pub(crate) fn set_scale(&self, scale: f32) {
        if scale.is_finite() && scale > 0.0 {
            self.scale.set(scale);
        }
    }

    pub(crate) fn set_focused_callback(&self, callback: FocusedCallback) {
        self.focused_callback.set(Some(callback));
    }

    pub(crate) fn has_keyboard(&self) -> bool {
        self.focused.get().is_some()
    }

    pub(crate) fn attach(
        self: &Rc<Self>,
        id: NativeViewId,
        view: NonNull<c_void>,
    ) -> Option<Box<dyn Any>> {
        let subcompositor = self.subcompositor.as_ref()?;
        let key = view.as_ptr() as usize;
        if self.parent.id().as_ptr() as usize == key {
            log::error!("a GPUI window can't host its own surface");
            return None;
        }
        let previous = OWNERS.with_borrow(|owners| owners.get(&key).cloned());
        if let Some((owner, previous_id)) = previous
            && let Some(owner) = owner.upgrade()
        {
            owner.detach(previous_id);
        }
        self.detach(id);
        let surface_id =
            unsafe { ObjectId::from_ptr(wl_surface::WlSurface::interface(), view.as_ptr().cast()) }
                .map_err(|_| anyhow::anyhow!("a native view on Wayland must be a wl_surface"))
                .log_err()?;
        let surface = wl_surface::WlSurface::from_id(&self.connection, surface_id)
            .map_err(|error| anyhow::anyhow!("{error:?}"))
            .log_err()?;
        let subsurface = subcompositor.get_subsurface(&surface, &self.parent, &self.qh, ());
        subsurface.set_desync();
        subsurface.set_position(PARKED_POSITION, PARKED_POSITION);
        self.views.borrow_mut().push(AttachedView {
            id,
            key,
            subsurface: Some(subsurface),
            position: None,
        });
        OWNERS.with_borrow_mut(|owners| {
            owners.insert(key, (Rc::downgrade(self), id));
        });
        self.connection.flush().log_err();
        Some(Box::new(WaylandNativeViewAttachment {
            views: Rc::downgrade(self),
            id,
        }))
    }

    pub(crate) fn detach(&self, id: NativeViewId) {
        let removed = {
            let mut views = self.views.borrow_mut();
            let Some(index) = views.iter().position(|attached| attached.id == id) else {
                return;
            };
            views.remove(index)
        };
        self.stacked.borrow_mut().retain(|stacked| *stacked != id);
        if self.focused.get() == Some(id) {
            self.set_focused(None);
        }
        OWNERS.with_borrow_mut(|owners| {
            if owners
                .get(&removed.key)
                .is_some_and(|(owner, owned)| *owned == id && owner.as_ptr() == self as *const _)
            {
                owners.remove(&removed.key);
            }
        });
        if let Some(subsurface) = removed.subsurface {
            subsurface.destroy();
        }
        self.connection.flush().log_err();
    }

    pub(crate) fn detach_all(&self) {
        let ids: Vec<_> = self.views.borrow().iter().map(|view| view.id).collect();
        for id in ids {
            self.detach(id);
        }
    }

    pub(crate) fn has_views(&self) -> bool {
        !self.views.borrow().is_empty()
    }

    pub(crate) fn place(&self, scene: &Scene) -> bool {
        if self.views.borrow().is_empty() {
            return false;
        }
        let scale = self.scale.get();
        let mut shown_order = Vec::new();
        let mut positions = Vec::new();
        for native_view in scene.attached_native_views() {
            if shown_order.contains(&native_view.id) {
                continue;
            }
            if let Some(position) = logical_origin(native_view, scale) {
                shown_order.push(native_view.id);
                positions.push((native_view.id, position));
            }
        }
        let mut changed = false;
        for attached in self.views.borrow_mut().iter_mut() {
            let position = positions
                .iter()
                .find(|(id, _)| *id == attached.id)
                .map(|(_, position)| *position);
            if attached.position != position {
                attached.position = position;
                let (x, y) = position.unwrap_or((PARKED_POSITION, PARKED_POSITION));
                if let Some(subsurface) = &attached.subsurface {
                    subsurface.set_position(x, y);
                }
                changed = true;
            }
        }
        if *self.stacked.borrow() != shown_order {
            for id in shown_order.iter().rev() {
                if let Some(subsurface) = self
                    .views
                    .borrow()
                    .iter()
                    .find(|attached| attached.id == *id)
                    .and_then(|attached| attached.subsurface.clone())
                {
                    subsurface.place_above(&self.parent);
                }
            }
            *self.stacked.borrow_mut() = shown_order;
            changed = true;
        }
        changed
    }

    pub(crate) fn set_focused(&self, id: Option<NativeViewId>) {
        self.focused.set(id);
        let Some(host) = &self.host else {
            return;
        };
        let view = id.and_then(|id| {
            self.views
                .borrow()
                .iter()
                .find(|attached| attached.id == id)
                .map(|attached| attached.key as u64)
        });
        host.set_native_keyboard(self.parent.id().as_ptr() as usize as u64, view);
    }

    pub(crate) fn notify_focused(&self, id: NativeViewId) {
        if self.focused.get() == Some(id) {
            return;
        }
        self.focused.set(Some(id));
        let Some(mut callback) = self.focused_callback.take() else {
            return;
        };
        callback(id);
        let replaced = self.focused_callback.take();
        self.focused_callback.set(replaced.or(Some(callback)));
    }
}

fn logical_origin(native_view: &PaintNativeView, scale: f32) -> Option<(i32, i32)> {
    let bounds = native_view.bounds;
    if bounds
        .intersect(&native_view.content_mask.bounds)
        .is_empty()
    {
        return None;
    }
    let x = (bounds.origin.x.0 / scale).round();
    let y = (bounds.origin.y.0 / scale).round();
    (x.is_finite() && y.is_finite()).then(|| {
        (
            x.clamp(i32::MIN as f32, i32::MAX as f32) as i32,
            y.clamp(i32::MIN as f32, i32::MAX as f32) as i32,
        )
    })
}
