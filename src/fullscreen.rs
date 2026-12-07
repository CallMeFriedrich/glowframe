//! One borderless topmost window per covered monitor (SPEC §5.1).

use winit::dpi::{PhysicalPosition, PhysicalSize};
use winit::event_loop::ActiveEventLoop;
use winit::monitor::MonitorHandle;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowId, WindowLevel};

use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    BLACK_BRUSH, FillRect, GetDC, GetMonitorInfoW, GetStockObject, HBRUSH,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, ReleaseDC, ValidateRect,
};
use winit::platform::windows::WindowAttributesExtWindows;

use crate::settings::model::BackgroundMode;
use windows::Win32::System::Power::{
    ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GWL_STYLE, GetClientRect, GetWindowLongPtrW, HWND_TOPMOST, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_SHOWWINDOW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
    WS_CAPTION, WS_CLIPCHILDREN, WS_EX_APPWINDOW, WS_EX_CLIENTEDGE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_WINDOWEDGE, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU,
    WS_THICKFRAME,
};

use crate::render::Surface;
use crate::settings::{MonitorMode, Settings};

pub struct MonitorWindow {
    /// Declared before `window` so the swap chain is released first.
    pub surface: Option<Surface>,
    pub window: Window,
    pub mode: MonitorMode,
    /// Physical rectangle the window must cover exactly (monitor, or its
    /// work area when the taskbar stays visible).
    pub rect: (PhysicalPosition<i32>, PhysicalSize<u32>),
    /// Real transparency via DirectComposition (SPEC §5.1 v1.5).
    pub transparent: bool,
    /// Monitor device name and whether it is the Windows primary.
    pub name: String,
    pub primary: bool,
}

impl MonitorWindow {
    pub fn id(&self) -> WindowId {
        self.window.id()
    }

    /// Restores borderless popup style and the exact monitor rectangle if
    /// anything (DPI change, shell, winit) changed them. Returns true if the
    /// window had drifted.
    pub fn enforce_rect(&self) -> bool {
        let Some(hwnd) = hwnd(&self.window) else {
            return false;
        };
        let (pos, size) = self.rect;
        let ok_pos = self.window.outer_position().is_ok_and(|p| p == pos);
        let ok_size = self.window.outer_size() == size;
        // SAFETY: reading the style of our own window.
        let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) };
        let ok_style = style & (WS_CAPTION.0 | WS_THICKFRAME.0) as isize == 0;
        if ok_pos && ok_size && ok_style {
            return false;
        }
        tracing::warn!(
            ?pos,
            ?size,
            ok_pos,
            ok_size,
            ok_style,
            "fullscreen window drifted, restoring"
        );
        set_popup(hwnd, pos, size);
        true
    }
}

/// Identity of the current monitor layout; a change triggers a rebuild.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorSignature(Vec<(String, PhysicalPosition<i32>, PhysicalSize<u32>, bool)>);

pub fn monitor_signature(event_loop: &ActiveEventLoop) -> MonitorSignature {
    let primary = event_loop.primary_monitor();
    let mut v: Vec<_> = event_loop
        .available_monitors()
        .map(|m| {
            let is_primary = primary.as_ref() == Some(&m);
            (monitor_name(&m), m.position(), m.size(), is_primary)
        })
        .collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    MonitorSignature(v)
}

fn monitor_name(m: &MonitorHandle) -> String {
    m.name().unwrap_or_else(|| format!("{:?}", m.position()))
}

/// Creates the windows for all monitors that are not `Free`.
pub fn create_windows(event_loop: &ActiveEventLoop, settings: &Settings) -> Vec<MonitorWindow> {
    let primary = event_loop.primary_monitor();
    let mut out = Vec::new();
    for monitor in event_loop.available_monitors() {
        let name = monitor_name(&monitor);
        let is_primary = primary.as_ref() == Some(&monitor);
        let mode = settings.monitor_mode(&name, is_primary);
        if mode == MonitorMode::Free {
            continue;
        }
        // No winit fullscreen: its borderless mode could fall back to a
        // captioned window of logical size on the second monitor. The popup
        // style and the exact rectangle are set (and enforced) by us.
        let (pos, size) = if settings.background.keep_taskbar {
            work_area(monitor.position(), monitor.size())
        } else {
            (monitor.position(), monitor.size())
        };
        let transparent = mode == MonitorMode::Animation
            && settings.background.mode == BackgroundMode::Transparent;
        let attrs = Window::default_attributes()
            .with_title("Glowframe")
            .with_visible(false)
            .with_decorations(false)
            .with_resizable(false)
            .with_window_level(WindowLevel::AlwaysOnTop)
            .with_position(pos)
            .with_inner_size(size)
            // DirectComposition content only, no GDI redirection surface.
            .with_no_redirection_bitmap(transparent);
        match event_loop.create_window(attrs) {
            Ok(window) => {
                if let Some(hwnd) = hwnd(&window) {
                    set_popup(hwnd, pos, size);
                    if mode == MonitorMode::Black {
                        paint_black(&window);
                    }
                }
                tracing::info!(
                    monitor = %name, ?mode, primary = is_primary, ?pos, ?size,
                    scale = monitor.scale_factor(), "window created"
                );
                window.request_redraw();
                out.push(MonitorWindow {
                    surface: None,
                    window,
                    mode,
                    rect: (pos, size),
                    transparent,
                    name: name.clone(),
                    primary: is_primary,
                });
            }
            Err(e) => tracing::error!(error = %e, monitor = %name, "window creation failed"),
        }
    }
    // Keyboard focus (Esc) goes to the first animation window.
    if let Some(w) = out
        .iter()
        .find(|w| w.mode == MonitorMode::Animation)
        .or(out.first())
    {
        focus(&w.window);
    }
    out
}

/// Work area (monitor minus taskbar) of the monitor at `pos`/`size`.
fn work_area(
    pos: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
) -> (PhysicalPosition<i32>, PhysicalSize<u32>) {
    let center = POINT {
        x: pos.x + size.width as i32 / 2,
        y: pos.y + size.height as i32 / 2,
    };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain monitor query with a correctly sized out struct.
    let ok = unsafe {
        let hmon = MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(hmon, &mut info).as_bool()
    };
    let r = info.rcWork;
    if !ok || r.right <= r.left || r.bottom <= r.top {
        return (pos, size);
    }
    (
        PhysicalPosition::new(r.left, r.top),
        PhysicalSize::new((r.right - r.left) as u32, (r.bottom - r.top) as u32),
    )
}

pub fn hwnd(window: &Window) -> Option<HWND> {
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut _)),
        _ => None,
    }
}

pub fn focus(window: &Window) {
    window.focus_window();
    if let Some(h) = hwnd(window) {
        // SAFETY: valid window handle owned by this thread.
        let _ = unsafe { SetForegroundWindow(h) };
    }
}

/// Borderless popup (no caption, no frame), no taskbar entry
/// (WS_EX_TOOLWINDOW), topmost, exactly covering `pos`/`size`, and shown.
fn set_popup(hwnd: HWND, pos: PhysicalPosition<i32>, size: PhysicalSize<u32>) {
    // SAFETY: valid window handle owned by this thread.
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        let style = (style
            & !((WS_CAPTION.0
                | WS_THICKFRAME.0
                | WS_SYSMENU.0
                | WS_MINIMIZEBOX.0
                | WS_MAXIMIZEBOX.0) as isize))
            | (WS_POPUP.0 | WS_CLIPCHILDREN.0) as isize;
        SetWindowLongPtrW(hwnd, GWL_STYLE, style);
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let ex = (ex & !((WS_EX_APPWINDOW.0 | WS_EX_WINDOWEDGE.0 | WS_EX_CLIENTEDGE.0) as isize))
            | (WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0) as isize;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            pos.x,
            pos.y,
            size.width as i32,
            size.height as i32,
            SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

/// Fills the client area black via GDI. Black monitors are painted once and
/// only again when Windows asks for it (no render loop).
pub fn paint_black(window: &Window) {
    let Some(hwnd) = hwnd(window) else { return };
    // SAFETY: valid window handle; the DC is released before returning.
    unsafe {
        let mut rect = RECT::default();
        if GetClientRect(hwnd, &mut rect).is_err() {
            return;
        }
        let hdc = GetDC(Some(hwnd));
        if hdc.is_invalid() {
            return;
        }
        FillRect(hdc, &rect, HBRUSH(GetStockObject(BLACK_BRUSH).0));
        ReleaseDC(Some(hwnd), hdc);
        let _ = ValidateRect(Some(hwnd), None);
    }
}

/// Returns idle memory pages to Windows after GPU/OpenGL use. The graphics
/// drivers stay loaded once used and keep their heaps; trimming moves these
/// rarely touched pages out of the working set (they are paged back in on
/// access).
pub fn trim_working_set() {
    // SAFETY: (-1, -1) is the documented "trim" request for the own process.
    let r = unsafe {
        windows::Win32::System::Threading::SetProcessWorkingSetSize(
            windows::Win32::System::Threading::GetCurrentProcess(),
            usize::MAX,
            usize::MAX,
        )
    };
    match r {
        Ok(()) => tracing::debug!("working set trimmed"),
        Err(e) => tracing::debug!(error = %e, "working set trim failed"),
    }
}

/// Prevents screensaver and display sleep while the mode is active.
pub fn keep_awake(on: bool) {
    let flags = if on {
        ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED
    } else {
        ES_CONTINUOUS
    };
    // SAFETY: plain flag call on the event loop thread.
    let prev = unsafe { SetThreadExecutionState(flags) };
    if prev.0 == 0 {
        tracing::warn!(on, "SetThreadExecutionState failed");
    }
}
