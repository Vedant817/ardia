#include "ardia/linux/ac_linux_wayland_host.h"

#include <algorithm>
#include <cmath>
#include <map>
#include <string_view>

#include "base/no_destructor.h"
#include "chrome/browser/ui/browser_window/public/browser_window_interface.h"
#include "ui/aura/window.h"
#include "ui/aura/window_tree_host.h"
#include "ui/base/base_window.h"
#include "ui/base/ozone_buildflags.h"
#include "ui/gfx/geometry/rect.h"
#include "ui/gfx/native_ui_types.h"
#include "ui/ozone/platform_selection.h"

#if BUILDFLAG(SUPPORTS_OZONE_WAYLAND)
extern void (*g_ardia_wayland_after_dispatch)();
extern void (*g_ardia_wayland_hosted_page_focused)(void* page_surface);
extern void (*g_ardia_wayland_hosted_page_gone)(void* page_surface);

namespace ui {
void* ArdiaWaylandDisplay();
void* ArdiaWaylandHostedSurface(gfx::AcceleratedWidget widget);
bool ArdiaWaylandHostedAttach(gfx::AcceleratedWidget widget,
                              void* host_surface,
                              void* host_xdg_surface,
                              void* host_toplevel,
                              int offset_x_dip,
                              int offset_y_dip);
void ArdiaWaylandHostedDetach(gfx::AcceleratedWidget widget);
void ArdiaWaylandHostedSetKeyboard(gfx::AcceleratedWidget widget, bool wanted);
void ArdiaWaylandHostGone(void* host_surface);
bool ArdiaWaylandHostedHasKeyboard(gfx::AcceleratedWidget widget);
}
#endif

namespace ardiacore::linux_app {

namespace {

std::map<uint64_t, WaylandHostWindow>& Hosts() {
  static base::NoDestructor<std::map<uint64_t, WaylandHostWindow>> hosts;
  return *hosts;
}

aura::WindowTreeHost* TreeHostOf(BrowserWindowInterface* browser) {
  if (!browser) {
    return nullptr;
  }
  ui::BaseWindow* window = browser->GetWindow();
  gfx::NativeWindow native = window ? window->GetNativeWindow() : nullptr;
  return native ? native->GetHost() : nullptr;
}

#if BUILDFLAG(SUPPORTS_OZONE_WAYLAND)
gfx::AcceleratedWidget WidgetOf(BrowserWindowInterface* browser) {
  aura::WindowTreeHost* host = TreeHostOf(browser);
  return host ? host->GetAcceleratedWidget() : gfx::kNullAcceleratedWidget;
}
#endif

int ToDip(int value, double scale) {
  return static_cast<int>(std::lround(value / (scale > 0.0 ? scale : 1.0)));
}

}

bool IsRunningOnWayland() {
  const char* platform = ui::GetOzonePlatformName();
  return platform && std::string_view(platform) == "wayland";
}

void* EngineWaylandDisplay() {
#if BUILDFLAG(SUPPORTS_OZONE_WAYLAND)
  return IsRunningOnWayland() ? ui::ArdiaWaylandDisplay() : nullptr;
#else
  return nullptr;
#endif
}

std::optional<WaylandHostWindow> WaylandHostFromSurface(
    const ArdiaEngineWindowSurface* surface) {
  if (!surface || surface->kind != ARDIA_ENGINE_SURFACE_WAYLAND ||
      surface->size < sizeof(ArdiaEngineWindowSurface) ||
      !surface->nativeSurface || !surface->nativeShellSurface ||
      surface->windowHandle !=
          static_cast<uint64_t>(reinterpret_cast<uintptr_t>(surface->nativeSurface))) {
    return std::nullopt;
  }
  return WaylandHostWindow{surface->nativeSurface, surface->nativeShellSurface,
                           surface->nativeToplevel};
}

void RememberWaylandHost(uint64_t handle, const WaylandHostWindow& host) {
  Hosts()[handle] = host;
}

void ForgetWaylandHost(uint64_t handle) {
  auto found = Hosts().find(handle);
  if (found == Hosts().end()) {
    return;
  }
#if BUILDFLAG(SUPPORTS_OZONE_WAYLAND)
  ui::ArdiaWaylandHostGone(found->second.surface);
#endif
  Hosts().erase(found);
}

std::optional<WaylandHostWindow> WaylandHostOf(uint64_t handle) {
  auto found = Hosts().find(handle);
  if (found == Hosts().end()) {
    return std::nullopt;
  }
  return found->second;
}

void* WaylandPageSurfaceOf(BrowserWindowInterface* browser) {
#if BUILDFLAG(SUPPORTS_OZONE_WAYLAND)
  const gfx::AcceleratedWidget widget = WidgetOf(browser);
  return widget != gfx::kNullAcceleratedWidget
             ? ui::ArdiaWaylandHostedSurface(widget)
             : nullptr;
#else
  return nullptr;
#endif
}

bool ShowWaylandPageInParent(BrowserWindowInterface* browser,
                             uint64_t parent,
                             int x,
                             int y,
                             int width,
                             int height,
                             double scale) {
#if BUILDFLAG(SUPPORTS_OZONE_WAYLAND)
  const std::optional<WaylandHostWindow> host = WaylandHostOf(parent);
  const gfx::AcceleratedWidget widget = WidgetOf(browser);
  if (!host || widget == gfx::kNullAcceleratedWidget) {
    return false;
  }
  if (!ui::ArdiaWaylandHostedAttach(widget, host->surface, host->shell_surface,
                                    host->toplevel, ToDip(x, scale),
                                    ToDip(y, scale))) {
    return false;
  }
  if (aura::WindowTreeHost* tree_host = TreeHostOf(browser)) {
    tree_host->SetBoundsInPixels(
        gfx::Rect(0, 0, std::max(1, width), std::max(1, height)));
  }
  return true;
#else
  return false;
#endif
}

void HideWaylandPage(BrowserWindowInterface* browser) {
#if BUILDFLAG(SUPPORTS_OZONE_WAYLAND)
  const gfx::AcceleratedWidget widget = WidgetOf(browser);
  if (widget != gfx::kNullAcceleratedWidget) {
    ui::ArdiaWaylandHostedDetach(widget);
  }
#endif
}

void SetWaylandPageKeyboard(BrowserWindowInterface* browser, bool wanted) {
#if BUILDFLAG(SUPPORTS_OZONE_WAYLAND)
  const gfx::AcceleratedWidget widget = WidgetOf(browser);
  if (widget != gfx::kNullAcceleratedWidget) {
    ui::ArdiaWaylandHostedSetKeyboard(widget, wanted);
  }
#endif
}

bool WaylandPageHasKeyboard(BrowserWindowInterface* browser) {
#if BUILDFLAG(SUPPORTS_OZONE_WAYLAND)
  const gfx::AcceleratedWidget widget = WidgetOf(browser);
  return widget != gfx::kNullAcceleratedWidget &&
         ui::ArdiaWaylandHostedHasKeyboard(widget);
#else
  return false;
#endif
}

void InstallWaylandHooks(const WaylandHooks& hooks) {
#if BUILDFLAG(SUPPORTS_OZONE_WAYLAND)
  g_ardia_wayland_after_dispatch = hooks.after_dispatch;
  g_ardia_wayland_hosted_page_focused = hooks.page_focused;
  g_ardia_wayland_hosted_page_gone = hooks.page_gone;
#endif
}

}
