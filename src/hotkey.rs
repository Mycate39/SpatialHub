//! Raccourci clavier global (Ctrl+Win+Alt+C par défaut) qui bascule la sortie entre
//! Casque et Enceintes, et petit indicateur affiché quelques instants à l'écran.
//!
//! Tout tourne dans un fil dédié avec sa propre boucle de messages Windows.

use crate::audio::EngineState;
use crate::audio::Shared;
use crate::config::{OutputMode, Preset};
use std::cell::RefCell;
use std::sync::Arc;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateRoundRectRgn, CreateSolidBrush,
    DEFAULT_CHARSET, DT_CENTER, DT_LEFT, DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW, EndPaint, FillRect,
    GetMonitorInfoW, HFONT, HGDIOBJ, InvalidateRect, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, SelectObject, SetBkMode, SetTextColor, SetWindowRgn, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetForegroundWindow, GetMessageW, HWND_TOPMOST, KillTimer,
    LWA_ALPHA, MSG, RegisterClassW, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetLayeredWindowAttributes, SetTimer,
    SetWindowPos, ShowWindow, TranslateMessage, WM_HOTKEY, WM_PAINT, WM_TIMER, WNDCLASSW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

pub const DEFAULT_HOTKEY: &str = "Ctrl+Win+Alt+C";

/// Durée d'affichage de l'indicateur.
const OSD_MS: u32 = 1500;
/// Fréquence de vérification du préréglage appliqué.
const PRESET_POLL_MS: u32 = 400;

/// Analyse « Ctrl+Win+Alt+C », « Alt+Shift+F9 »…
pub fn parse(spec: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let mut mods = MOD_NOREPEAT;
    let mut vk = None;
    for part in spec.split('+').map(|p| p.trim().to_lowercase()) {
        match part.as_str() {
            "ctrl" | "control" | "ctl" => mods |= MOD_CONTROL,
            "alt" => mods |= MOD_ALT,
            "shift" | "maj" => mods |= MOD_SHIFT,
            "win" | "windows" => mods |= MOD_WIN,
            k if k.len() == 1 => {
                let c = k.chars().next()?.to_ascii_uppercase();
                if !c.is_ascii_alphanumeric() {
                    return None;
                }
                vk = Some(c as u32);
            }
            k if k.starts_with('f') => {
                let n: u32 = k[1..].parse().ok()?;
                if !(1..=24).contains(&n) {
                    return None;
                }
                vk = Some(0x70 + n - 1);
            }
            _ => return None,
        }
    }
    // Au moins un modificateur, pour ne pas voler une touche seule.
    if mods == MOD_NOREPEAT {
        return None;
    }
    vk.map(|v| (mods, v))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Osd {
    Casque,
    Enceintes,
    NoOutput,
    Film,
    Musique,
    Jeu,
}

impl Osd {
    fn texts(self) -> (&'static str, &'static str) {
        // Glyphes de la police Segoe MDL2 Assets : E7F6 = casque, E7F5 = haut-parleurs,
        // E714 = vidéo, E8D6 = note de musique, E7FC = manette.
        match self {
            Osd::Casque => ("\u{E7F6}", tr!("Casque", "Headphones")),
            Osd::Enceintes => ("\u{E7F5}", tr!("Enceintes", "Speakers")),
            Osd::NoOutput => ("\u{E7BA}", tr!("Aucune sortie", "No output")),
            Osd::Film => ("\u{E714}", crate::config::Preset::Film.label()),
            Osd::Musique => ("\u{E8D6}", crate::config::Preset::Musique.label()),
            Osd::Jeu => ("\u{E7FC}", crate::config::Preset::Jeu.label()),
        }
    }

    pub fn from_preset(p: Preset) -> Self {
        match p {
            Preset::Film => Osd::Film,
            Preset::Musique => Osd::Musique,
            Preset::Jeu => Osd::Jeu,
        }
    }

    pub fn from_arg(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "enceintes" => Osd::Enceintes,
            "film" => Osd::Film,
            "musique" => Osd::Musique,
            "jeu" => Osd::Jeu,
            _ => Osd::Casque,
        }
    }
}

thread_local! {
    static CURRENT: RefCell<Osd> = const { RefCell::new(Osd::Casque) };
}

fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16)
}

fn scale() -> f32 {
    unsafe { GetDpiForSystem() as f32 / 96.0 }
}

fn font(height: f32, weight: i32, face: PCWSTR) -> HFONT {
    unsafe {
        CreateFontW(
            -(height as i32),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            face,
        )
    }
}

unsafe extern "system" fn osd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let s = scale();
                let mut rc = RECT::default();
                let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc);
                let bg = CreateSolidBrush(rgb(28, 31, 36));
                FillRect(hdc, &rc, bg);
                let _ = DeleteObject(HGDIOBJ(bg.0));
                SetBkMode(hdc, TRANSPARENT);

                let (glyph, label) = CURRENT.with(|c| c.borrow().texts());
                let icon_font = font(30.0 * s, 400, w!("Segoe MDL2 Assets"));
                let text_font = font(22.0 * s, 600, w!("Segoe UI"));

                let mut icon_rc = RECT { left: rc.left + (14.0 * s) as i32, right: rc.left + (62.0 * s) as i32, ..rc };
                let old = SelectObject(hdc, HGDIOBJ(icon_font.0));
                SetTextColor(hdc, rgb(43, 179, 163));
                let mut g: Vec<u16> = glyph.encode_utf16().collect();
                DrawTextW(hdc, &mut g, &mut icon_rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);

                SelectObject(hdc, HGDIOBJ(text_font.0));
                SetTextColor(hdc, rgb(240, 242, 245));
                let mut text_rc = RECT { left: rc.left + (72.0 * s) as i32, ..rc };
                let mut t: Vec<u16> = label.encode_utf16().collect();
                DrawTextW(hdc, &mut t, &mut text_rc, DT_LEFT | DT_VCENTER | DT_SINGLELINE);

                SelectObject(hdc, old);
                let _ = DeleteObject(HGDIOBJ(icon_font.0));
                let _ = DeleteObject(HGDIOBJ(text_font.0));
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_TIMER => {
                let _ = KillTimer(Some(hwnd), 1);
                let _ = ShowWindow(hwnd, SW_HIDE);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

fn create_osd_window() -> windows::core::Result<HWND> {
    unsafe {
        let instance = GetModuleHandleW(PCWSTR::null())?;
        let class = w!("SpatialHubOsd");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(osd_proc),
            hInstance: instance.into(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE,
            class,
            w!("SpatialHub OSD"),
            WS_POPUP,
            0,
            0,
            10,
            10,
            None,
            None,
            Some(instance.into()),
            None,
        )?;
        SetLayeredWindowAttributes(hwnd, COLORREF(0), 240, LWA_ALPHA)?;
        Ok(hwnd)
    }
}

/// Affiche l'indicateur en bas de l'écran actif. Renvoie sa position (x, y, largeur, hauteur).
fn show_osd(hwnd: HWND, what: Osd) -> (i32, i32, i32, i32) {
    CURRENT.with(|c| *c.borrow_mut() = what);
    unsafe {
        let s = scale();
        let (w, h) = ((250.0 * s) as i32, (68.0 * s) as i32);
        let mon = MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut info);
        let work = info.rcWork;
        let x = work.left + (work.right - work.left - w) / 2;
        let y = work.bottom - h - (90.0 * s) as i32;
        let radius = (18.0 * s) as i32;
        SetWindowRgn(hwnd, Some(CreateRoundRectRgn(0, 0, w + 1, h + 1, radius, radius)), true);
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        let _ = InvalidateRect(Some(hwnd), None, true);
        SetTimer(Some(hwnd), 1, OSD_MS, None);
        (x, y, w, h)
    }
}

/// Bascule Casque <-> Enceintes pour la sortie en cours ; renvoie ce qu'il faut afficher.
fn toggle(shared: &Shared) -> Osd {
    let Some(out) = shared.status().output else {
        return Osd::NoOutput;
    };
    let cfg = shared.config();
    let is_headphones = match cfg.output_mode_for(&out.id) {
        OutputMode::Casque => true,
        OutputMode::Enceintes => false,
        OutputMode::Auto => out.form_factor.is_headphones(),
    };
    let (mode, osd) =
        if is_headphones { (OutputMode::Enceintes, Osd::Enceintes) } else { (OutputMode::Casque, Osd::Casque) };
    shared.update_config(|c| c.set_output_mode(&out.id, mode));
    log::info!("raccourci : sortie « {} » passée en {}", out.name, osd.texts().1.to_lowercase());
    osd
}

/// Lance le fil du raccourci. L'état (actif ou erreur) est écrit dans `shared.hotkey_status`.
/// Le même fil affiche aussi l'indicateur quand le préréglage appliqué change (Film, Musique, Jeu).
pub fn spawn(shared: Arc<Shared>, spec: String) {
    std::thread::Builder::new()
        .name("spatialhub-raccourci".into())
        .spawn(move || {
            let set_status = |s: String| *shared.hotkey_status.lock().unwrap() = s;
            let osd = match create_osd_window() {
                Ok(h) => Some(h),
                Err(e) => {
                    log::warn!("indicateur à l'écran indisponible : {e}");
                    None
                }
            };
            match parse(&spec) {
                None => {
                    set_status(tr!(format!("Raccourci « {spec} » invalide"), format!("Invalid shortcut \"{spec}\"")))
                }
                Some((mods, vk)) => match unsafe { RegisterHotKey(None, 1, mods, vk) } {
                    Ok(()) => {
                        set_status(spec.clone());
                        log::info!("raccourci {spec} actif");
                    }
                    Err(e) => {
                        log::warn!("raccourci {spec} : {e}");
                        set_status(tr!(
                            format!("{spec} est déjà pris par une autre application"),
                            format!("{spec} is already used by another app")
                        ));
                    }
                },
            }
            // Minuterie du fil (sans fenêtre) : surveille le préréglage appliqué.
            unsafe { SetTimer(None, 0, PRESET_POLL_MS, None) };
            let mut shown_preset: Option<Preset> = None;
            let mut msg = MSG::default();
            unsafe {
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    if msg.message == WM_HOTKEY {
                        let what = toggle(&shared);
                        if let Some(h) = osd {
                            show_osd(h, what);
                        }
                        continue;
                    }
                    if msg.message == WM_TIMER && msg.hwnd.0.is_null() {
                        let st = shared.status();
                        if st.state == EngineState::Running {
                            let changed = shown_preset.is_some_and(|p| p != st.preset);
                            if changed
                                && shared.config().osd_presets
                                && let Some(h) = osd
                            {
                                log::info!("préréglage appliqué : {}", st.preset.label());
                                show_osd(h, Osd::from_preset(st.preset));
                            }
                            shown_preset = Some(st.preset);
                        }
                        continue;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        })
        .expect("fil du raccourci");
}

/// Affiche l'indicateur sans rien changer (vérification visuelle), puis rend la main.
pub fn demo_osd(what: Osd, millis: u64) -> Option<(i32, i32, i32, i32)> {
    let hwnd = create_osd_window().ok()?;
    let rect = show_osd(hwnd, what);
    let visible = unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd).as_bool() };
    log::info!("indicateur visible : {visible}");
    let end = std::time::Instant::now() + std::time::Duration::from_millis(millis);
    let mut msg = MSG::default();
    while std::time::Instant::now() < end {
        unsafe {
            while windows::Win32::UI::WindowsAndMessaging::PeekMessageW(
                &mut msg,
                None,
                0,
                0,
                windows::Win32::UI::WindowsAndMessaging::PM_REMOVE,
            )
            .as_bool()
            {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    Some(rect)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_default() {
        let (m, vk) = parse(DEFAULT_HOTKEY).unwrap();
        assert_eq!(vk, 'C' as u32);
        assert_eq!(m, MOD_NOREPEAT | MOD_CONTROL | MOD_WIN | MOD_ALT);
    }

    #[test]
    fn rejects_bad_specs() {
        assert!(parse("C").is_none());
        assert!(parse("Ctrl+Pomme").is_none());
        assert_eq!(parse("alt+shift+f9").unwrap().1, 0x78);
    }
}
