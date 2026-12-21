//! Lancement avec Windows (clé HKCU\…\Run) et instance unique.

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_SUCCESS, GetLastError};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW, RegOpenKeyExW,
    RegQueryValueExW, RegSetValueExW,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE,
    SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow};
use windows::core::{PCWSTR, w};

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const VALUE: PCWSTR = w!("SpatialHub");
const INSTANCE_MUTEX: PCWSTR = w!("Local\\SpatialHubInstanceUnique");
const QUIT_EVENT: PCWSTR = w!("Local\\SpatialHubQuitter");

fn open(access: windows::Win32::System::Registry::REG_SAM_FLAGS) -> Option<HKEY> {
    let mut key = HKEY::default();
    unsafe { (RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, None, access, &mut key) == ERROR_SUCCESS).then_some(key) }
}

pub fn is_enabled() -> bool {
    let Some(key) = open(KEY_READ) else { return false };
    unsafe {
        let found = RegQueryValueExW(key, VALUE, None, None, None, None) == ERROR_SUCCESS;
        let _ = RegCloseKey(key);
        found
    }
}

pub fn set_enabled(enabled: bool) -> Result<(), String> {
    let key = open(KEY_SET_VALUE).ok_or("clé de démarrage inaccessible")?;
    let result = unsafe {
        if enabled {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let cmd = format!("\"{}\" --tray", exe.display());
            let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            RegSetValueExW(key, VALUE, None, REG_SZ, Some(bytes))
        } else {
            RegDeleteValueW(key, VALUE)
        }
    };
    unsafe {
        let _ = RegCloseKey(key);
    }
    if result == ERROR_SUCCESS || !enabled {
        Ok(())
    } else {
        Err(tr!(format!("erreur registre {}", result.0), format!("registry error {}", result.0)))
    }
}

/// Renvoie false si SpatialHub tourne déjà (et ramène alors sa fenêtre au premier plan).
/// `wait` : temps laissé à l'instance précédente pour se fermer (redémarrage après mise à jour).
pub fn claim_single_instance(wait: std::time::Duration) -> bool {
    let start = std::time::Instant::now();
    unsafe {
        let mut handle = CreateMutexW(None, true, INSTANCE_MUTEX);
        while handle.is_ok() && GetLastError() == ERROR_ALREADY_EXISTS && start.elapsed() < wait {
            if let Ok(h) = handle {
                let _ = windows::Win32::Foundation::CloseHandle(h);
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
            handle = CreateMutexW(None, true, INSTANCE_MUTEX);
        }
        if handle.is_ok() && GetLastError() == ERROR_ALREADY_EXISTS {
            if let Ok(hwnd) = FindWindowW(PCWSTR::null(), w!("SpatialHub")) {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
            return false;
        }
        // Le mutex reste ouvert jusqu'à la fin du processus.
        std::mem::forget(handle);
        true
    }
}

/// Attend (dans un fil à part) qu'une autre commande demande l'arrêt (`--quit`), puis appelle `on_quit`.
pub fn listen_for_quit(on_quit: impl FnOnce() + Send + 'static) {
    let Ok(event) = (unsafe { CreateEventW(None, false, false, QUIT_EVENT) }) else {
        log::warn!("arrêt à distance indisponible");
        return;
    };
    let raw = event.0 as isize;
    let _ = std::thread::Builder::new().name("spatialhub-arret".into()).spawn(move || {
        unsafe {
            WaitForSingleObject(windows::Win32::Foundation::HANDLE(raw as *mut _), INFINITE);
        }
        log::info!("arrêt demandé par une autre commande");
        on_quit();
    });
}

/// `--quit` : demande à l'instance ouverte de quitter proprement (comme « Quitter » dans le menu)
/// et attend sa fin, 10 s au plus. Renvoie false si aucune instance ne tournait ou si elle n'a pas fini.
pub fn request_quit() -> bool {
    unsafe {
        let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, QUIT_EVENT) else {
            return false;
        };
        let sent = SetEvent(event).is_ok();
        let _ = CloseHandle(event);
        if !sent {
            return false;
        }
        for _ in 0..100 {
            match OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, INSTANCE_MUTEX) {
                Ok(m) => {
                    let _ = CloseHandle(m);
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                Err(_) => return true,
            }
        }
        false
    }
}
