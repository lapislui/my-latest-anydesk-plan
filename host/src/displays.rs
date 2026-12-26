//! The monitors ffmpeg's `ddagrab` can capture, in the same order as its `output_idx`
//! (the outputs of the first graphics adapter), with their place on the Windows desktop so
//! direct-touch mouse positions land on the monitor being streamed.

/// A monitor's rectangle on the Windows virtual desktop, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// Monitors in `ddagrab` order. Empty if they can't be listed.
#[cfg(windows)]
pub fn list() -> Vec<Rect> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    let mut out = Vec::new();
    // SAFETY: COM calls on interfaces we own; each result is checked.
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return out };
        let Ok(adapter) = factory.EnumAdapters1(0) else { return out };
        let mut i = 0;
        while let Ok(output) = adapter.EnumOutputs(i) {
            if let Ok(desc) = output.GetDesc() {
                let r = desc.DesktopCoordinates;
                out.push(Rect { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top });
            }
            i += 1;
        }
    }
    out
}

/// PCI vendor numbers of the graphics cards, the one `list` looks at first. Empty if they can't
/// be listed.
#[cfg(windows)]
pub fn vendors() -> Vec<u32> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    let mut out = Vec::new();
    // SAFETY: COM calls on interfaces we own; each result is checked.
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else { return out };
        while let Ok(adapter) = factory.EnumAdapters1(out.len() as u32) {
            out.push(adapter.GetDesc1().map_or(0, |d| d.VendorId));
        }
    }
    out
}

#[cfg(not(windows))]
pub fn vendors() -> Vec<u32> {
    Vec::new()
}

#[cfg(not(windows))]
pub fn list() -> Vec<Rect> {
    Vec::new()
}

/// The primary monitor. Windows always places it at 0,0.
#[cfg(windows)]
pub fn primary() -> Rect {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    // SAFETY: plain Win32 calls with value arguments.
    unsafe { Rect { x: 0, y: 0, w: GetSystemMetrics(SM_CXSCREEN), h: GetSystemMetrics(SM_CYSCREEN) } }
}

#[cfg(not(windows))]
pub fn primary() -> Rect {
    virtual_screen()
}

/// The whole Windows desktop across all monitors.
#[cfg(windows)]
pub fn virtual_screen() -> Rect {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    };
    // SAFETY: plain Win32 calls with value arguments.
    unsafe {
        Rect {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            w: GetSystemMetrics(SM_CXVIRTUALSCREEN),
            h: GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}

#[cfg(not(windows))]
pub fn virtual_screen() -> Rect {
    Rect { x: 0, y: 0, w: 1920, h: 1080 }
}

/// Maps a phone position (0..=65535 across the streamed monitor) to SendInput's
/// virtual-desktop coordinates (0..=65535 across all monitors).
pub fn to_virtual(monitor: Rect, desk: Rect, x: u16, y: u16) -> (i32, i32) {
    let px = monitor.x as i64 + (x as i64 * (monitor.w.max(1) as i64 - 1)) / 65535;
    let py = monitor.y as i64 + (y as i64 * (monitor.h.max(1) as i64 - 1)) / 65535;
    let nx = ((px - desk.x as i64) * 65535) / (desk.w.max(2) as i64 - 1);
    let ny = ((py - desk.y as i64) * 65535) / (desk.h.max(2) as i64 - 1);
    (nx.clamp(0, 65535) as i32, ny.clamp(0, 65535) as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_second_monitor_into_virtual_desktop() {
        // 1920x1080 laptop panel on the left, 2560x1440 monitor on the right.
        let left = Rect { x: 0, y: 0, w: 1920, h: 1080 };
        let right = Rect { x: 1920, y: 0, w: 2560, h: 1440 };
        let desk = Rect { x: 0, y: 0, w: 4480, h: 1440 };
        assert_eq!(to_virtual(left, desk, 0, 0), (0, 0));
        assert_eq!(to_virtual(right, desk, 65535, 65535), (65535, 65535));
        let (x, _) = to_virtual(right, desk, 0, 0);
        assert_eq!(x, 1920 * 65535 / 4479);
        // A monitor left of the primary has negative coordinates.
        let neg = Rect { x: -1280, y: 0, w: 1280, h: 1024 };
        let desk2 = Rect { x: -1280, y: 0, w: 3200, h: 1080 };
        assert_eq!(to_virtual(neg, desk2, 0, 0), (0, 0));
    }
}
