//! « Applis en direct » : certaines applications (lecteurs de musique…) sortent directement sur
//! la vraie sortie au lieu du câble, sans effet. Même mécanisme que « Paramètres › Son ›
//! Mélangeur de volume › Sortie » par application.
//!
//! Windows n'a pas d'API publique pour ça : on passe par la fabrique WinRT interne
//! `Windows.Media.Internal.AudioPolicyConfig` (utilisée aussi par EarTrumpet). Si elle change un
//! jour, la fonction se désactive proprement et l'interface l'indique.

use super::Shared;
use super::devices;
use crate::auto::source::SourceVote;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{IAudioSessionControl2, IAudioSessionManager2};
use windows::Win32::System::Com::CLSCTX_ALL;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::WinRT::RoGetActivationFactory;
use windows::core::{GUID, HRESULT, HSTRING, IUnknown, Interface};

/// Ce que le fil publie pour l'interface.
#[derive(Clone, Debug, Default)]
pub struct RoutingInfo {
    /// Applications qui envoient du son dans le câble en ce moment (noms d'exécutables).
    pub cable_apps: Vec<String>,
    /// Application d'où vient principalement le son du câble.
    pub main_source: Option<String>,
    /// Applications « en direct » actuellement redirigées.
    pub routed: Vec<String>,
    /// Message si la redirection est impossible sur cette version de Windows.
    pub error: Option<String>,
    /// Jeu détecté récemment (pour l'option « seulement pendant un jeu »).
    pub game: Option<String>,
}

/// Après avoir quitté le jeu (Alt+Tab compris), on attend un peu avant de remettre la musique
/// dans SpatialHub : un passage rapide sur Discord ne fait pas tout basculer.
const GAME_GRACE: Duration = Duration::from_secs(15);

/// Lecteurs de musique : signalés dans la liste des applis en direct, et préréglage Musique en
/// automatique quand le son vient principalement d'eux (sauf règle contraire dans `app_rules`).
pub const MUSIC_APPS: &[&str] = &[
    "airplay2win.exe",
    "spotify.exe",
    "deezer.exe",
    "tidal.exe",
    "applemusic.exe",
    "itunes.exe",
    "amazon music.exe",
    "musicbee.exe",
    "foobar2000.exe",
    "aimp.exe",
    "winamp.exe",
    "youtube music desktop app.exe",
];

macro_rules! policy_interface {
    ($name:ident, $iid:expr) => {
        #[repr(transparent)]
        #[derive(Clone)]
        struct $name(IUnknown);
        unsafe impl Interface for $name {
            type Vtable = windows::core::IUnknown_Vtbl;
            const IID: GUID = GUID::from_u128($iid);
        }
    };
}
// Windows 10 21H2 et Windows 11 / versions plus anciennes de Windows 10.
policy_interface!(PolicyConfig, 0xab3d4648_e242_459f_b02f_541c70306324);
policy_interface!(PolicyConfigOld, 0x2a59116d_6c4f_45e0_a74f_707e3fef9258);

/// Emplacement de `SetPersistedDefaultAudioEndpoint` dans la table virtuelle :
/// 3 (IUnknown) + 3 (IInspectable) + 19 méthodes non utilisées.
const SET_PERSISTED_SLOT: usize = 25;
type SetPersistedFn = unsafe extern "system" fn(*mut c_void, u32, i32, i32, *mut c_void) -> HRESULT;
type GetPersistedFn = unsafe extern "system" fn(*mut c_void, u32, i32, i32, *mut *mut c_void) -> HRESULT;
const E_RENDER: i32 = 0;
const ROLES: [i32; 2] = [0, 1]; // eConsole, eMultimedia
const RENDER_INTERFACE: &str = "{e6327cad-dcec-4949-ae8a-991e976a79d2}";

struct Policy(IUnknown);

impl Policy {
    fn new() -> windows::core::Result<Self> {
        let class = HSTRING::from("Windows.Media.Internal.AudioPolicyConfig");
        unsafe {
            match RoGetActivationFactory::<PolicyConfig>(&class) {
                Ok(f) => Ok(Self(f.0)),
                Err(_) => RoGetActivationFactory::<PolicyConfigOld>(&class).map(|f| Self(f.0)),
            }
        }
    }

    /// Envoie le son du processus vers `device_id` (identifiant MMDevice), ou vers la sortie par
    /// défaut de Windows si `None`.
    fn set(&self, pid: u32, device_id: Option<&str>) -> windows::core::Result<()> {
        let path = device_id.map(|id| HSTRING::from(format!(r"\\?\SWD#MMDEVAPI#{id}#{RENDER_INTERFACE}")));
        unsafe {
            let this = self.0.as_raw();
            let vtable = *(this as *const *const usize);
            let f: SetPersistedFn = std::mem::transmute(*vtable.add(SET_PERSISTED_SLOT));
            let raw: *mut c_void = match &path {
                Some(h) => std::mem::transmute_copy(h),
                None => std::ptr::null_mut(),
            };
            for role in ROLES {
                f(this, pid, E_RENDER, role, raw).ok()?;
            }
        }
        Ok(())
    }

    /// Sortie choisie pour ce processus (chemin d'interface), vide si sortie par défaut.
    fn get(&self, pid: u32) -> windows::core::Result<String> {
        unsafe {
            let this = self.0.as_raw();
            let vtable = *(this as *const *const usize);
            let f: GetPersistedFn = std::mem::transmute(*vtable.add(SET_PERSISTED_SLOT + 1));
            let mut raw: *mut c_void = std::ptr::null_mut();
            f(this, pid, E_RENDER, ROLES[1], &mut raw).ok()?;
            // Prend possession de la chaîne renvoyée (libérée à la fin).
            let h: HSTRING = std::mem::transmute(raw);
            Ok(h.to_string_lossy())
        }
    }
}

/// pid -> nom d'exécutable en minuscules.
fn processes() -> HashMap<u32, String> {
    let mut map = HashMap::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return map;
        };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                map.insert(e.th32ProcessID, String::from_utf16_lossy(&e.szExeFile[..len]).to_lowercase());
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    map
}

/// Processus qui ont une session audio ouverte sur le périphérique, avec leur vumètre.
fn sessions(device_id: &str) -> Vec<(u32, Option<IAudioMeterInformation>)> {
    let get = || -> windows::core::Result<Vec<_>> {
        let dev = devices::get_device(device_id)?;
        let mut pids = Vec::new();
        unsafe {
            let mgr: IAudioSessionManager2 = dev.Activate(CLSCTX_ALL, None)?;
            let list = mgr.GetSessionEnumerator()?;
            for i in 0..list.GetCount()? {
                let ctl: IAudioSessionControl2 = list.GetSession(i)?.cast()?;
                if let Ok(pid) = ctl.GetProcessId()
                    && pid != 0
                {
                    pids.push((pid, ctl.cast().ok()));
                }
            }
        }
        Ok(pids)
    };
    get().unwrap_or_default()
}

pub fn run(shared: std::sync::Arc<Shared>) {
    devices::com_init();
    let policy = match Policy::new() {
        Ok(p) => Some(p),
        Err(e) => {
            log::warn!("redirection par application indisponible : {e}");
            shared.routing.lock().unwrap().error = Some(
                tr!(
                    "Cette version de Windows ne permet pas de rediriger les applis.",
                    "This version of Windows can't redirect apps."
                )
                .into(),
            );
            None
        }
    };
    let own_pid = std::process::id();
    // pid -> (exe, sortie choisie)
    let mut applied: HashMap<u32, (String, String)> = HashMap::new();
    let own_exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()))
        .unwrap_or_default();
    // Dernier jeu vu au premier plan, et quand.
    let mut last_game: Option<(String, Instant)> = None;
    let mut vote = SourceVote::default();
    let mut last_sample = Instant::now();

    while !shared.is_quitting() {
        let cfg = shared.config();
        let status = shared.status();
        let procs = processes();
        if let Some(app) = crate::auto::foreground::current()
            && app.exe != own_exe
            && crate::auto::is_game(&cfg, &app)
        {
            if last_game.as_ref().map(|(n, _)| n != &app.exe).unwrap_or(true) {
                log::info!("jeu au premier plan : {}", app.exe);
            }
            last_game = Some((app.exe, Instant::now()));
        }
        if last_game.as_ref().is_some_and(|(_, t)| t.elapsed() > GAME_GRACE) {
            log::info!("plus de jeu au premier plan");
            last_game = None;
        }
        let active = !cfg.direct_only_in_game || last_game.is_some();
        let wanted: HashSet<String> =
            if active { cfg.direct_apps.iter().map(|s| s.to_lowercase()).collect() } else { HashSet::new() };

        let cable_sessions: Vec<(String, Option<IAudioMeterInformation>)> = status
            .source
            .as_ref()
            .map(|s| sessions(&s.id))
            .unwrap_or_default()
            .into_iter()
            .filter(|(pid, _)| *pid != own_pid)
            .filter_map(|(pid, meter)| Some((procs.get(&pid)?.clone(), meter)))
            .filter(|(exe, _)| exe != "spatialhub.exe")
            .collect();
        vote.retain(|exe| cable_sessions.iter().any(|(e, _)| e == exe));
        let mut cable_apps: Vec<String> = cable_sessions.iter().map(|(exe, _)| exe.clone()).collect();
        cable_apps.sort();
        cable_apps.dedup();
        if shared.routing.lock().unwrap().cable_apps != cable_apps {
            log::info!("applis dans le câble : {}", cable_apps.join(", "));
        }

        if let Some(policy) = &policy {
            applied.retain(|pid, _| procs.contains_key(pid));
            // Applis retirées de la liste (ou plus de sortie) : retour à la sortie par défaut.
            let target = status.output.as_ref().map(|o| o.id.clone());
            let stale: Vec<u32> = applied
                .iter()
                .filter(|(_, (exe, dev))| !wanted.contains(exe) || target.as_ref() != Some(dev))
                .map(|(pid, _)| *pid)
                .collect();
            for pid in stale {
                if let Some((exe, _)) = applied.remove(&pid) {
                    match policy.set(pid, None) {
                        Ok(()) => log::info!("{exe} (pid {pid}) revient sur la sortie par défaut"),
                        Err(e) => log::warn!("{exe} (pid {pid}) : {e}"),
                    }
                }
            }
            if let Some(dev) = &target {
                for (pid, exe) in procs.iter().filter(|(_, exe)| wanted.contains(*exe)) {
                    if applied.contains_key(pid) {
                        continue;
                    }
                    match policy.set(*pid, Some(dev)) {
                        Ok(()) => {
                            let ok = policy.get(*pid).map(|p| p.contains(dev.as_str())).unwrap_or(false);
                            log::info!("{exe} (pid {pid}) envoyé directement vers la sortie (vérifié : {ok})")
                        }
                        Err(e) => log::debug!("{exe} (pid {pid}) : {e}"),
                    }
                    // Même en cas d'échec, on ne réessaie pas à chaque tour.
                    applied.insert(*pid, (exe.clone(), dev.clone()));
                }
            }
        }

        {
            let mut info = shared.routing.lock().unwrap();
            info.cable_apps = cable_apps;
            info.game = last_game.as_ref().map(|(n, _)| n.clone());
            let mut routed: Vec<String> = applied.values().map(|(exe, _)| exe.clone()).collect();
            routed.sort();
            routed.dedup();
            info.routed = routed;
        }
        for _ in 0..15 {
            if shared.is_quitting() {
                break;
            }
            let levels: Vec<(String, f32)> = cable_sessions
                .iter()
                .filter_map(|(exe, m)| Some((exe.clone(), unsafe { m.as_ref()?.GetPeakValue() }.ok()?)))
                .collect();
            vote.update(&levels, last_sample.elapsed().as_secs_f32().min(1.0));
            last_sample = Instant::now();
            {
                let mut info = shared.routing.lock().unwrap();
                if info.main_source.as_deref() != vote.main() {
                    log::info!("son principal : {}", vote.main().unwrap_or("aucun"));
                    info.main_source = vote.main().map(str::to_string);
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    // En quittant, tout le monde revient sur la sortie par défaut de Windows.
    if let Some(policy) = &policy {
        for (pid, (exe, _)) in applied {
            if policy.set(pid, None).is_ok() {
                log::info!("{exe} (pid {pid}) revient sur la sortie par défaut");
            }
        }
    }
}
