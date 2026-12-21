//! Réglages de l'utilisateur, sauvegardés dans %APPDATA%\SpatialHub\config.toml.

use crate::dsp::room::FilterParams;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Preset {
    Film,
    Musique,
    Jeu,
}

impl Preset {
    pub const ALL: [Preset; 3] = [Preset::Film, Preset::Musique, Preset::Jeu];

    pub fn label(self) -> &'static str {
        match self {
            Preset::Film => tr!("Film", "Movie"),
            Preset::Musique => tr!("Musique", "Music"),
            Preset::Jeu => tr!("Jeu", "Game"),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum OutputMode {
    Auto,
    Casque,
    Enceintes,
}

/// Égaliseur 3 bandes, gains en dB (0 = neutre).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
#[serde(default)]
pub struct Equalizer {
    pub low: f32,
    pub mid: f32,
    pub high: f32,
}

impl Equalizer {
    pub fn gains(&self) -> [f32; 3] {
        [self.low, self.mid, self.high]
    }
}

/// Basses « franches » d'une sortie (voir `dsp::bass`).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
#[serde(default)]
pub struct BassProfile {
    /// 0 = désactivé, 1 = effet complet.
    pub amount: f32,
    /// Un caisson de basses joue le grave : pas d'harmoniques de substitution.
    pub subwoofer: bool,
}

/// Les trois curseurs simples, entre 0 et 1.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct Sliders {
    /// Force de l'effet spatial.
    pub intensity: f32,
    /// Taille / présence de la pièce virtuelle.
    pub room: f32,
    /// Largeur de la scène sonore.
    pub width: f32,
}

impl Sliders {
    pub fn defaults(p: Preset) -> Self {
        match p {
            Preset::Film => Sliders { intensity: 0.85, room: 0.5, width: 0.55 },
            Preset::Musique => Sliders { intensity: 0.6, room: 0.35, width: 0.6 },
            Preset::Jeu => Sliders { intensity: 0.8, room: 0.3, width: 0.45 },
        }
    }

    pub fn filter_params(&self, speakers: bool) -> FilterParams {
        FilterParams { intensity: self.intensity, room: self.room, width: self.width, speakers }
    }

    /// Envoi vers la réverbération tardive.
    pub fn reverb_send(&self, speakers: bool) -> f32 {
        let s = self.intensity * (0.04 + 0.3 * self.room);
        if speakers { s * 0.35 } else { s }
    }

    pub fn rt60(&self) -> f32 {
        0.2 + 0.6 * self.room
    }

    pub fn xtc(&self, speakers: bool) -> f32 {
        if speakers { 0.9 * self.intensity } else { 0.0 }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct AppRule {
    /// Nom de l'exécutable, ex. « spotify.exe ».
    pub exe: String,
    pub preset: Preset,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    /// Choix automatique du préréglage.
    pub auto_preset: bool,
    /// Préréglage utilisé quand `auto_preset` est désactivé.
    pub preset: Preset,
    pub film: Sliders,
    pub musique: Sliders,
    pub jeu: Sliders,
    /// Mode casque/enceintes choisi à la main, par identifiant de sortie (absent = automatique).
    /// Utile quand Windows se trompe, ex. des enceintes branchées sur la prise casque.
    pub output_modes: BTreeMap<String, OutputMode>,
    /// Identifiant du périphérique de sortie ; None = choix automatique.
    pub output_device: Option<String>,
    /// Identifiant du câble virtuel ; None = VB-Audio détecté automatiquement.
    pub source_device: Option<String>,
    pub auto_level: bool,
    pub eq: Equalizer,
    /// Basses par sortie (identifiant du périphérique) ; absente = désactivé.
    pub bass: BTreeMap<String, BassProfile>,
    pub detect_app: bool,
    pub detect_content: bool,
    pub app_rules: Vec<AppRule>,
    /// Applications dont le mode automatique ne tient pas compte.
    pub ignored_apps: Vec<String>,
    /// Applications envoyées directement sur la vraie sortie, sans effet (ex. musique en jeu).
    pub direct_apps: Vec<String>,
    /// Ne rediriger les applis en direct que pendant un jeu (sinon : tout le temps).
    pub direct_only_in_game: bool,
    /// Petit indicateur à l'écran quand le préréglage appliqué change.
    pub osd_presets: bool,
    /// Le volume de Windows (qui règle le câble) est recopié sur la vraie sortie.
    pub sync_volume: bool,
    /// Recherche régulière d'une nouvelle version sur GitHub.
    pub check_updates: bool,
    /// Raccourci global qui bascule Casque / Enceintes (pris en compte au redémarrage).
    pub hotkey: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_preset: true,
            preset: Preset::Film,
            film: Sliders::defaults(Preset::Film),
            musique: Sliders::defaults(Preset::Musique),
            jeu: Sliders::defaults(Preset::Jeu),
            output_modes: BTreeMap::new(),
            output_device: None,
            source_device: None,
            auto_level: true,
            eq: Equalizer::default(),
            bass: BTreeMap::new(),
            detect_app: true,
            detect_content: true,
            app_rules: default_app_rules(),
            ignored_apps: Vec::new(),
            direct_apps: Vec::new(),
            direct_only_in_game: true,
            osd_presets: true,
            sync_volume: true,
            check_updates: true,
            hotkey: crate::hotkey::DEFAULT_HOTKEY.to_string(),
        }
    }
}

impl Config {
    pub fn sliders(&self, p: Preset) -> Sliders {
        match p {
            Preset::Film => self.film,
            Preset::Musique => self.musique,
            Preset::Jeu => self.jeu,
        }
    }

    pub fn sliders_mut(&mut self, p: Preset) -> &mut Sliders {
        match p {
            Preset::Film => &mut self.film,
            Preset::Musique => &mut self.musique,
            Preset::Jeu => &mut self.jeu,
        }
    }

    pub fn output_mode_for(&self, device_id: &str) -> OutputMode {
        self.output_modes.get(device_id).copied().unwrap_or(OutputMode::Auto)
    }

    pub fn bass_for(&self, device_id: &str) -> BassProfile {
        self.bass.get(device_id).copied().unwrap_or_default()
    }

    pub fn set_bass(&mut self, device_id: &str, p: BassProfile) {
        if p == BassProfile::default() {
            self.bass.remove(device_id);
        } else {
            self.bass.insert(device_id.to_string(), p);
        }
    }

    pub fn set_output_mode(&mut self, device_id: &str, mode: OutputMode) {
        if mode == OutputMode::Auto {
            self.output_modes.remove(device_id);
        } else {
            self.output_modes.insert(device_id.to_string(), mode);
        }
    }

    pub fn path() -> PathBuf {
        data_dir().join("config.toml")
    }

    /// Met à jour les réglages restés sur d'anciennes valeurs par défaut.
    fn migrate(&mut self) {
        // Ancien préréglage Jeu (intensité 100 %, pièce 15 %), jugé « creux » : jamais retouché
        // par l'utilisateur, il passe aux nouvelles valeurs.
        if self.jeu == (Sliders { intensity: 1.0, room: 0.15, width: 0.45 }) {
            self.jeu = Sliders::defaults(Preset::Jeu);
        }
    }

    pub fn load() -> Self {
        let path = Self::path();
        match std::fs::read_to_string(&path) {
            Ok(text) => match toml::from_str::<Config>(&text) {
                Ok(mut c) => {
                    c.migrate();
                    c
                }
                Err(e) => {
                    log::warn!("config illisible ({e}), valeurs par défaut utilisées");
                    Self::default()
                }
            },
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match toml::to_string_pretty(self) {
            Ok(text) => {
                if let Err(e) = std::fs::write(&path, text) {
                    log::warn!("impossible d'enregistrer la config : {e}");
                }
            }
            Err(e) => log::warn!("sérialisation de la config : {e}"),
        }
    }
}

pub fn data_dir() -> PathBuf {
    // Dossier de données remplaçable (tests, version portable).
    if let Some(dir) = std::env::var_os("SPATIALHUB_DATA_DIR") {
        return PathBuf::from(dir);
    }
    std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(".")).join("SpatialHub")
}

fn default_app_rules() -> Vec<AppRule> {
    let music = [
        "spotify.exe",
        "deezer.exe",
        "tidal.exe",
        "itunes.exe",
        "applemusic.exe",
        "foobar2000.exe",
        "musicbee.exe",
        "aimp.exe",
        "winamp.exe",
        "qobuz.exe",
        "amazon music.exe",
        "audacious.exe",
    ];
    let film = [
        "vlc.exe",
        "mpc-hc64.exe",
        "mpc-hc.exe",
        "mpc-be64.exe",
        "potplayermini64.exe",
        "plex.exe",
        "plex htpc.exe",
        "kodi.exe",
        "mpv.exe",
        "stremio.exe",
        "jellyfin media player.exe",
        "video.ui.exe",
        "netflix.exe",
        "disneyplus.exe",
        "primevideo.exe",
    ];
    music
        .iter()
        .map(|e| AppRule { exe: e.to_string(), preset: Preset::Musique })
        .chain(film.iter().map(|e| AppRule { exe: e.to_string(), preset: Preset::Film }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_toml() {
        let c = Config::default();
        let text = toml::to_string_pretty(&c).unwrap();
        let back: Config = toml::from_str(&text).unwrap();
        assert_eq!(c, back);
    }

    #[test]
    fn output_modes_roundtrip() {
        let mut c = Config::default();
        let id = "{0.0.0.00000000}.{706541f9-4ffe-43cc-9a85-58adac8b0da6}";
        c.set_output_mode(id, OutputMode::Enceintes);
        let back: Config = toml::from_str(&toml::to_string_pretty(&c).unwrap()).unwrap();
        assert_eq!(back.output_mode_for(id), OutputMode::Enceintes);
        assert_eq!(back.output_mode_for("autre"), OutputMode::Auto);
        c.set_output_mode(id, OutputMode::Auto);
        assert!(c.output_modes.is_empty());
    }

    #[test]
    fn partial_config_uses_defaults() {
        let c: Config = toml::from_str("enabled = false").unwrap();
        assert!(!c.enabled);
        assert!(c.auto_preset);
    }
}
