//! Mise à jour depuis les versions publiées sur GitHub (page Releases du dépôt).
//!
//! Vérification : API GitHub `releases/latest`, comparée à la version compilée. Installation :
//! téléchargement de `spatialhub.exe` (taille et empreinte SHA-256 vérifiées), l'exe en cours est
//! renommé (Windows le permet même lancé), le nouveau prend sa place puis est lancé avec
//! `--after-update` : il attend que l'ancienne instance soit fermée avant de démarrer.

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Networking::WinInet::{
    HTTP_QUERY_FLAG_NUMBER, HTTP_QUERY_STATUS_CODE, HttpQueryInfoW, INTERNET_FLAG_NO_CACHE_WRITE, INTERNET_FLAG_RELOAD,
    INTERNET_OPEN_TYPE_PRECONFIG, InternetCloseHandle, InternetOpenUrlW, InternetOpenW, InternetReadFile,
};
use windows::core::{HSTRING, PCWSTR};

pub const REPO: &str = "Mycate39/SpatialHub";
const ASSET: &str = "spatialhub.exe";
/// Intervalle entre deux vérifications automatiques.
pub const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);
/// Délai avant la première vérification (le démarrage de Windows est déjà assez chargé).
pub const FIRST_CHECK_AFTER: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    /// Sans le « v » : « 0.2.1 ».
    pub version: String,
    pub url: String,
    pub size: u64,
    pub sha256: Option<String>,
    pub page: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum State {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    /// Progression du téléchargement, de 0 à 1.
    Downloading(f32),
    /// Nouvel exe en place : l'app va redémarrer.
    Restarting,
    Failed(String),
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// « v0.10.2 » -> (0, 10, 2). Les suffixes (« -beta ») sont ignorés.
fn parse_version(v: &str) -> Option<(u32, u32, u32)> {
    let v = v.trim().trim_start_matches(['v', 'V']);
    let core = v.split(['-', '+']).next()?;
    let mut it = core.split('.').map(|n| n.parse::<u32>());
    let major = it.next()?.ok()?;
    let minor = it.next().unwrap_or(Ok(0)).ok()?;
    let patch = it.next().unwrap_or(Ok(0)).ok()?;
    Some((major, minor, patch))
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// Requête HTTPS GET complète (WinInet suit les redirections de GitHub vers son stockage).
fn http_get(url: &str, accept: &str, mut progress: impl FnMut(usize)) -> Result<Vec<u8>, String> {
    unsafe {
        let agent = HSTRING::from(format!("SpatialHub/{}", current_version()));
        let net = InternetOpenW(&agent, INTERNET_OPEN_TYPE_PRECONFIG.0, PCWSTR::null(), PCWSTR::null(), 0);
        if net.is_null() {
            return Err(tr!("pas d'accès à Internet", "no Internet access").into());
        }
        let headers: Vec<u16> = format!("Accept: {accept}\r\n").encode_utf16().collect();
        let req = InternetOpenUrlW(
            net,
            &HSTRING::from(url),
            Some(&headers),
            INTERNET_FLAG_RELOAD | INTERNET_FLAG_NO_CACHE_WRITE,
            None,
        );
        let result = (|| {
            if req.is_null() {
                return Err(tr!("GitHub injoignable", "cannot reach GitHub").to_string());
            }
            let mut code: u32 = 0;
            let mut len = size_of::<u32>() as u32;
            let _ = HttpQueryInfoW(
                req,
                HTTP_QUERY_STATUS_CODE | HTTP_QUERY_FLAG_NUMBER,
                Some(&mut code as *mut u32 as *mut _),
                &mut len,
                None,
            );
            if code != 200 {
                return Err(tr!(format!("réponse HTTP {code}"), format!("HTTP status {code}")));
            }
            let mut out = Vec::new();
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let mut read = 0u32;
                InternetReadFile(req, buf.as_mut_ptr() as *mut _, buf.len() as u32, &mut read).map_err(|e| {
                    tr!(format!("téléchargement interrompu : {e}"), format!("download interrupted: {e}"))
                })?;
                if read == 0 {
                    break;
                }
                out.extend_from_slice(&buf[..read as usize]);
                progress(out.len());
                if out.len() > 200 * 1024 * 1024 {
                    return Err(tr!("réponse trop grosse", "reply too large").into());
                }
            }
            Ok(out)
        })();
        if !req.is_null() {
            let _ = InternetCloseHandle(req);
        }
        let _ = InternetCloseHandle(net);
        result
    }
}

/// Dernière version publiée, si elle est plus récente que `current`.
pub fn check(current: &str) -> Result<Option<Release>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let body = http_get(&url, "application/vnd.github+json", |_| {})?;
    let json: serde_json::Value =
        serde_json::from_slice(&body).map_err(|e| format!("{}: {e}", tr!("réponse illisible", "unreadable reply")))?;
    let tag = json["tag_name"].as_str().unwrap_or_default();
    if !is_newer(tag, current) {
        return Ok(None);
    }
    let asset = json["assets"]
        .as_array()
        .and_then(|a| a.iter().find(|x| x["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(ASSET))))
        .ok_or_else(|| tr!(format!("la version {tag} n'a pas de {ASSET}"), format!("release {tag} has no {ASSET}")))?;
    Ok(Some(Release {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        url: asset["browser_download_url"].as_str().unwrap_or_default().to_string(),
        size: asset["size"].as_u64().unwrap_or(0),
        sha256: asset["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).map(|d| d.to_lowercase()),
        page: json["html_url"].as_str().unwrap_or_default().to_string(),
    }))
}

/// Télécharge et vérifie le nouvel exe.
pub fn download(rel: &Release, mut progress: impl FnMut(f32)) -> Result<Vec<u8>, String> {
    if !rel.url.starts_with("https://github.com/") {
        return Err(tr!("adresse de téléchargement inattendue", "unexpected download address").into());
    }
    let total = rel.size.max(1) as f32;
    let bytes = http_get(&rel.url, "application/octet-stream", |n| progress((n as f32 / total).min(1.0)))?;
    if rel.size != 0 && bytes.len() as u64 != rel.size {
        return Err(tr!("fichier incomplet", "incomplete file").into());
    }
    if !bytes.starts_with(b"MZ") {
        return Err(tr!("le fichier n'est pas un programme Windows", "the file is not a Windows program").into());
    }
    if let Some(expected) = &rel.sha256 {
        let got: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        if &got != expected {
            return Err(tr!("empreinte SHA-256 incorrecte", "wrong SHA-256 checksum").into());
        }
    }
    Ok(bytes)
}

fn sibling(exe: &Path, suffix: &str) -> PathBuf {
    let stem = exe.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "spatialhub".into());
    exe.with_file_name(format!("{stem}.{suffix}.exe"))
}

/// Met `bytes` à la place de `exe` ; l'ancien est gardé à côté (`.old.exe`) jusqu'au prochain lancement.
pub fn replace_exe(exe: &Path, bytes: &[u8]) -> Result<(), String> {
    let fail = |e: std::io::Error| {
        tr!(format!("impossible de remplacer le programme : {e}"), format!("cannot replace the program: {e}"))
    };
    let new = sibling(exe, "update");
    let old = sibling(exe, "old");
    std::fs::write(&new, bytes).map_err(fail)?;
    let _ = std::fs::remove_file(&old);
    if let Err(e) = std::fs::rename(exe, &old) {
        let _ = std::fs::remove_file(&new);
        return Err(fail(e));
    }
    if let Err(e) = std::fs::rename(&new, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(fail(e));
    }
    Ok(())
}

/// Au démarrage : supprime les restes d'une mise à jour (l'ancien exe peut encore être verrouillé
/// un court instant par le processus qui se termine).
pub fn cleanup_later() {
    let Ok(exe) = std::env::current_exe() else { return };
    let _ = std::thread::Builder::new().name("spatialhub-nettoyage".into()).spawn(move || {
        for _ in 0..10 {
            let mut left = false;
            for f in [sibling(&exe, "old"), sibling(&exe, "update")] {
                if f.exists() && std::fs::remove_file(&f).is_err() {
                    left = true;
                }
            }
            if !left {
                return;
            }
            std::thread::sleep(Duration::from_secs(3));
        }
    });
}

/// Vérifications et installation en tâche de fond ; l'interface lit `state`.
pub struct Updater {
    pub state: Arc<Mutex<State>>,
    next_check: Instant,
}

impl Default for Updater {
    fn default() -> Self {
        Self { state: Arc::default(), next_check: Instant::now() + FIRST_CHECK_AFTER }
    }
}

impl Updater {
    pub fn state(&self) -> State {
        self.state.lock().unwrap().clone()
    }

    fn busy(&self) -> bool {
        matches!(self.state(), State::Checking | State::Downloading(_) | State::Restarting)
    }

    /// Vérification automatique quand c'est l'heure.
    pub fn tick(&mut self, enabled: bool, repaint: impl Fn() + Send + 'static) {
        if enabled && Instant::now() >= self.next_check && !self.busy() {
            // Une version déjà trouvée reste affichée sans redemander à GitHub.
            if !matches!(self.state(), State::Available(_)) {
                self.check_now(repaint);
            }
            self.next_check = Instant::now() + CHECK_EVERY;
        }
    }

    pub fn check_now(&mut self, repaint: impl Fn() + Send + 'static) {
        if self.busy() {
            return;
        }
        self.next_check = Instant::now() + CHECK_EVERY;
        *self.state.lock().unwrap() = State::Checking;
        let state = self.state.clone();
        let _ = std::thread::Builder::new().name("spatialhub-maj".into()).spawn(move || {
            let s = match check(current_version()) {
                Ok(Some(r)) => {
                    log::info!("mise à jour disponible : {}", r.version);
                    State::Available(r)
                }
                Ok(None) => State::UpToDate,
                Err(e) => {
                    log::warn!("vérification des mises à jour : {e}");
                    State::Failed(e)
                }
            };
            *state.lock().unwrap() = s;
            repaint();
        });
    }

    /// Télécharge, remplace l'exe puis appelle `restart` (qui arrête proprement l'app et lance la nouvelle).
    pub fn install(
        &mut self,
        rel: Release,
        repaint: impl Fn() + Send + 'static,
        restart: impl FnOnce(PathBuf) + Send + 'static,
    ) {
        if self.busy() {
            return;
        }
        *self.state.lock().unwrap() = State::Downloading(0.0);
        let state = self.state.clone();
        let _ = std::thread::Builder::new().name("spatialhub-maj".into()).spawn(move || {
            let result = (|| {
                let exe = std::env::current_exe().map_err(|e| e.to_string())?;
                let bytes = download(&rel, |p| {
                    *state.lock().unwrap() = State::Downloading(p);
                    repaint();
                })?;
                replace_exe(&exe, &bytes)?;
                Ok(exe)
            })();
            match result {
                Ok(exe) => {
                    log::info!("mise à jour {} installée, redémarrage", rel.version);
                    *state.lock().unwrap() = State::Restarting;
                    repaint();
                    restart(exe);
                }
                Err(e) => {
                    log::warn!("mise à jour : {e}");
                    *state.lock().unwrap() = State::Failed(e);
                    repaint();
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(is_newer("v0.2.0", "0.1.0"));
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("v1.0", "0.99.1"));
        assert!(!is_newer("v0.2.0", "0.2.0"));
        assert!(!is_newer("v0.1.9", "0.2.0"));
        assert!(!is_newer("nimporte", "0.2.0"));
        assert!(!is_newer("v0.2.0-beta", "0.2.0"));
    }

    #[test]
    fn replaces_the_exe_and_keeps_the_old_one() {
        let dir = std::env::temp_dir().join(format!("spatialhub-maj-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("spatialhub.exe");
        std::fs::write(&exe, b"ancien").unwrap();
        replace_exe(&exe, b"MZnouveau").unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"MZnouveau");
        assert_eq!(std::fs::read(dir.join("spatialhub.old.exe")).unwrap(), b"ancien");
        assert!(!dir.join("spatialhub.update.exe").exists());
        // Une deuxième mise à jour écrase l'ancien reste.
        replace_exe(&exe, b"MZencore").unwrap();
        assert_eq!(std::fs::read(dir.join("spatialhub.old.exe")).unwrap(), b"MZnouveau");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Interroge le vrai GitHub et télécharge le dernier exe publié (réseau nécessaire).
    #[test]
    #[ignore]
    fn diag_update() {
        let rel = check("0.0.1").expect("vérification").expect("une version publiée");
        println!("dernière version : {} ({} octets, sha256 {:?})", rel.version, rel.size, rel.sha256);
        let bytes = download(&rel, |_| {}).expect("téléchargement");
        println!("téléchargé et vérifié : {} octets", bytes.len());
        assert_eq!(check("999.0.0").unwrap(), None);
    }
}
