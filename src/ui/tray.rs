//! Icône de la zone de notification et son menu.

use super::icon;
use crate::audio::OutputKind;
use crate::config::{Config, Preset};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tray_icon::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

pub const ID_OPEN: &str = "open";
pub const ID_TOGGLE: &str = "toggle";
pub const ID_AUTO: &str = "auto";
pub const ID_FILM: &str = "film";
pub const ID_MUSIC: &str = "musique";
pub const ID_GAME: &str = "jeu";
pub const ID_QUIT: &str = "quit";
pub const ID_OUT_HEADPHONES: &str = "out_casque";
pub const ID_OUT_SPEAKERS: &str = "out_enceintes";
pub const ID_UPDATE: &str = "update";

pub fn preset_from_id(id: &str) -> Option<Preset> {
    match id {
        ID_FILM => Some(Preset::Film),
        ID_MUSIC => Some(Preset::Musique),
        ID_GAME => Some(Preset::Jeu),
        _ => None,
    }
}

pub struct Tray {
    icon: TrayIcon,
    toggle: CheckMenuItem,
    auto: CheckMenuItem,
    presets: [CheckMenuItem; 3],
    headphones: CheckMenuItem,
    speakers: CheckMenuItem,
    shown: Option<(bool, bool, Preset, Preset, OutputKind)>,
    menu: Menu,
    /// Entrée « Mettre à jour » en tête du menu, quand une nouvelle version existe.
    update: MenuItem,
    update_shown: Option<String>,
    /// Mis à vrai après un clic : Windows coche/décoche tout seul, il faut tout recaler.
    pub dirty: Arc<AtomicBool>,
}

fn make_icon(enabled: bool) -> Option<Icon> {
    Icon::from_rgba(icon::rgba(32, enabled), 32, 32).ok()
}

impl Tray {
    pub fn new() -> Result<Self, String> {
        let menu = Menu::new();
        let open = MenuItem::with_id(ID_OPEN, tr!("Ouvrir SpatialHub", "Open SpatialHub"), true, None);
        let toggle = CheckMenuItem::with_id(ID_TOGGLE, tr!("Son spatial activé", "Spatial sound on"), true, true, None);
        let auto = CheckMenuItem::with_id(ID_AUTO, tr!("Automatique", "Automatic"), true, true, None);
        let presets = [
            CheckMenuItem::with_id(ID_FILM, Preset::Film.label(), true, false, None),
            CheckMenuItem::with_id(ID_MUSIC, Preset::Musique.label(), true, false, None),
            CheckMenuItem::with_id(ID_GAME, Preset::Jeu.label(), true, false, None),
        ];
        let headphones =
            CheckMenuItem::with_id(ID_OUT_HEADPHONES, tr!("Sortie : casque", "Output: headphones"), true, false, None);
        let speakers =
            CheckMenuItem::with_id(ID_OUT_SPEAKERS, tr!("Sortie : enceintes", "Output: speakers"), true, false, None);
        let quit = MenuItem::with_id(ID_QUIT, tr!("Quitter", "Quit"), true, None);
        let sep1 = PredefinedMenuItem::separator();
        let sep2 = PredefinedMenuItem::separator();
        let sep3 = PredefinedMenuItem::separator();
        let sep4 = PredefinedMenuItem::separator();
        menu.append_items(&[
            &open,
            &sep1,
            &toggle,
            &sep2,
            &auto,
            &presets[0],
            &presets[1],
            &presets[2],
            &sep3,
            &headphones,
            &speakers,
            &sep4,
            &quit,
        ])
        .map_err(|e| e.to_string())?;
        let update = MenuItem::with_id(ID_UPDATE, "", true, None);
        let mut builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu.clone()))
            .with_menu_on_left_click(false)
            .with_tooltip("SpatialHub");
        if let Some(i) = make_icon(true) {
            builder = builder.with_icon(i);
        }
        let icon = builder.build().map_err(|e| e.to_string())?;
        Ok(Self {
            icon,
            toggle,
            auto,
            presets,
            headphones,
            speakers,
            shown: None,
            menu,
            update,
            update_shown: None,
            dirty: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Ajoute ou retire l'entrée de mise à jour.
    pub fn set_update(&mut self, version: Option<&str>) {
        if self.update_shown.as_deref() == version {
            return;
        }
        if self.update_shown.is_some() {
            let _ = self.menu.remove(&self.update);
        }
        if let Some(v) = version {
            self.update.set_text(tr!(format!("Mettre à jour vers {v}…"), format!("Update to {v}…")));
            let _ = self.menu.prepend(&self.update);
        }
        self.update_shown = version.map(str::to_string);
    }

    /// Met le menu et l'icône en accord avec la configuration (sans rien refaire si inchangé).
    pub fn sync(&mut self, cfg: &Config, effective: Preset, kind: OutputKind) {
        let state = (cfg.enabled, cfg.auto_preset, cfg.preset, effective, kind);
        let forced = self.dirty.swap(false, Ordering::Relaxed);
        if self.shown == Some(state) && !forced {
            return;
        }
        let enabled_changed = self.shown.map(|s| s.0) != Some(cfg.enabled);
        self.shown = Some(state);
        self.toggle.set_checked(cfg.enabled);
        self.auto.set_checked(cfg.auto_preset);
        for (item, p) in self.presets.iter().zip(Preset::ALL) {
            item.set_checked(!cfg.auto_preset && cfg.preset == p);
        }
        self.headphones.set_checked(kind == OutputKind::Casque);
        self.speakers.set_checked(kind == OutputKind::Enceintes);
        if enabled_changed {
            let _ = self.icon.set_icon(make_icon(cfg.enabled));
        }
        let tip = if !cfg.enabled {
            tr!("SpatialHub — désactivé", "SpatialHub — off").to_string()
        } else if cfg.auto_preset {
            format!("SpatialHub — Auto ({})", effective.label())
        } else {
            format!("SpatialHub — {}", effective.label())
        };
        let _ = self.icon.set_tooltip(Some(tip));
    }
}
