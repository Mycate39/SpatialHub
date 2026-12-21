//! Application au premier plan (nom de l'exécutable et plein écran).

use windows::Win32::Foundation::{CloseHandle, HWND, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_STYLE, GetClassNameW, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId,
    WS_CAPTION, WS_THICKFRAME,
};
use windows::core::PWSTR;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForegroundApp {
    /// Nom de fichier en minuscules, ex. « spotify.exe ».
    pub exe: String,
    /// Chemin complet en minuscules.
    pub path: String,
    /// Fenêtre sans bordure qui couvre tout l'écran (comportement typique d'un jeu).
    pub fullscreen: bool,
}

pub fn current() -> Option<ForegroundApp> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(process);
        ok.ok()?;
        let path = String::from_utf16_lossy(&buf[..len as usize]).to_lowercase();
        let exe = path.rsplit(['\\', '/']).next().unwrap_or("").to_string();
        Some(ForegroundApp { exe, path, fullscreen: is_fullscreen(hwnd) })
    }
}

unsafe fn is_fullscreen(hwnd: HWND) -> bool {
    unsafe {
        let mut class = [0u16; 64];
        let n = GetClassNameW(hwnd, &mut class);
        let class = String::from_utf16_lossy(&class[..n.max(0) as usize]);
        if class == "Progman" || class == "WorkerW" || class == "Shell_TrayWnd" {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() {
            return false;
        }
        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut info).as_bool() {
            return false;
        }
        let m = info.rcMonitor;
        let covers = r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom;
        // Une appli simplement agrandie garde un cadre redimensionnable ; un jeu non.
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let framed = style & (WS_CAPTION.0 | WS_THICKFRAME.0) != 0;
        covers && !framed
    }
}
