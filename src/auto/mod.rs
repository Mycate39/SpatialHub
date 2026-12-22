//! Réglage automatique, dans l'ordre : jeu au premier plan, application d'où vient principalement
//! le son (lecteur de musique, lecteur vidéo…), autre application connue au premier plan, puis
//! contenu sonore quand les applications ne suffisent pas.

pub mod content;
pub mod foreground;
pub mod source;

use crate::audio::routing::MUSIC_APPS;
use crate::config::{Config, Preset};
use crate::dsp::analysis::SharedFeatures;
use content::ContentClassifier;
use foreground::ForegroundApp;
use std::time::{Duration, Instant};

/// Indices de chemin typiques des jeux installés.
const GAME_PATHS: [&str; 8] = [
    "\\steamapps\\common\\",
    "\\epic games\\",
    "\\xboxgames\\",
    "\\riot games\\",
    "\\ubisoft game launcher\\games\\",
    "\\ea games\\",
    "\\gog galaxy\\games\\",
    "\\battle.net\\",
];

/// Applications qui ne disent rien du contenu (navigateurs, bureautique, messageries…).
const NEUTRAL_APPS: &[&str] = &[
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "opera.exe",
    "brave.exe",
    "explorer.exe",
    "discord.exe",
    "applicationframehost.exe",
    "claude.exe",
    "code.exe",
    "windowsterminal.exe",
    "slack.exe",
    "teams.exe",
    "ms-teams.exe",
    "outlook.exe",
    "olk.exe",
    "winword.exe",
    "excel.exe",
    "powerpnt.exe",
    "notepad.exe",
    "obs64.exe",
];

fn is_ignored(cfg: &Config, exe: &str) -> bool {
    cfg.ignored_apps.iter().any(|e| e.eq_ignore_ascii_case(exe))
}

/// Préréglage d'une application connue : règle de la configuration, sinon lecteur de musique.
fn known_app(cfg: &Config, exe: &str) -> Option<Preset> {
    if is_ignored(cfg, exe) {
        return None;
    }
    if let Some(rule) = cfg.app_rules.iter().find(|r| r.exe.eq_ignore_ascii_case(exe)) {
        return Some(rule.preset);
    }
    MUSIC_APPS.iter().any(|m| m.eq_ignore_ascii_case(exe)).then_some(Preset::Musique)
}

/// Choix d'après les applications : préréglage, explication, exécutable qui a décidé.
/// Un jeu au premier plan passe avant la musique jouée derrière.
fn from_apps(
    cfg: &Config,
    front: Option<&ForegroundApp>,
    main_source: Option<&str>,
) -> Option<(Preset, String, String)> {
    let front = front.and_then(|a| app_preset(cfg, a).map(|(p, why)| (p, why, a.exe.clone())));
    let front = front.map(|(p, why, exe)| (p, tr!(format!("application : {why}"), format!("app: {why}")), exe));
    if front.as_ref().is_some_and(|(p, _, _)| *p == Preset::Jeu) {
        return front;
    }
    let source = main_source.and_then(|exe| {
        let p = known_app(cfg, exe)?;
        Some((p, tr!(format!("son de {exe}"), format!("sound from {exe}")), exe.to_string()))
    });
    source.or(front)
}

/// Préréglage imposé par l'application, s'il y en a un.
pub fn app_preset(cfg: &Config, app: &ForegroundApp) -> Option<(Preset, String)> {
    if let Some(p) = known_app(cfg, &app.exe) {
        return Some((p, app.exe.clone()));
    }
    if NEUTRAL_APPS.contains(&app.exe.as_str()) || is_ignored(cfg, &app.exe) {
        return None;
    }
    if GAME_PATHS.iter().any(|p| app.path.contains(p)) {
        return Some((
            Preset::Jeu,
            tr!(format!("{} (jeu installé)", app.exe), format!("{} (installed game)", app.exe)),
        ));
    }
    if app.fullscreen {
        return Some((Preset::Jeu, tr!(format!("{} (plein écran)", app.exe), format!("{} (full screen)", app.exe))));
    }
    None
}

/// L'application au premier plan est-elle un jeu ?
pub fn is_game(cfg: &Config, app: &ForegroundApp) -> bool {
    matches!(app_preset(cfg, app), Some((Preset::Jeu, _)))
}

#[derive(Clone, Debug, PartialEq)]
pub struct AutoDecision {
    pub preset: Preset,
    /// Explication affichée à l'utilisateur.
    pub reason: String,
    pub app: Option<String>,
    /// Exécutable qui a imposé le préréglage (pour proposer de l'ignorer).
    pub decided_by_app: Option<String>,
    pub content: Option<Preset>,
}

pub struct AutoController {
    classifier: ContentClassifier,
    last_tick: Instant,
    last_app: Option<ForegroundApp>,
    decision: AutoDecision,
    own_exe: String,
}

impl AutoController {
    pub fn new(initial: Preset) -> Self {
        let own_exe = std::env::current_exe()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()))
            .unwrap_or_else(|| "spatialhub.exe".into());
        Self {
            classifier: ContentClassifier::default(),
            last_tick: Instant::now() - Duration::from_secs(10),
            last_app: None,
            decision: AutoDecision {
                preset: initial,
                reason: tr!("démarrage", "starting").into(),
                app: None,
                decided_by_app: None,
                content: None,
            },
            own_exe,
        }
    }

    /// À appeler régulièrement ; ne fait le travail que toutes les 500 ms.
    /// `main_source` : exécutable d'où vient principalement le son du câble.
    pub fn tick(&mut self, cfg: &Config, features: &SharedFeatures, main_source: Option<&str>) -> &AutoDecision {
        if self.last_tick.elapsed() < Duration::from_millis(500) {
            return &self.decision;
        }
        self.last_tick = Instant::now();

        if cfg.detect_app {
            if let Some(app) = foreground::current() {
                // Notre propre fenêtre ne change rien.
                if app.exe != self.own_exe {
                    self.last_app = Some(app);
                }
            }
        } else {
            self.last_app = None;
        }

        let content = if cfg.detect_content {
            match features.lock() {
                Ok(h) => self.classifier.update(&h),
                Err(_) => None,
            }
        } else {
            self.classifier.reset();
            None
        };

        let main_source = main_source.filter(|_| cfg.detect_app);
        let from_app = from_apps(cfg, self.last_app.as_ref(), main_source);
        let decided_by_app = from_app.as_ref().map(|(_, _, exe)| exe.clone());
        let (preset, reason) = match (from_app, content) {
            (Some((p, why, _)), _) => (p, why),
            (None, Some(p)) => {
                let what = p.label().to_lowercase();
                (p, tr!(format!("contenu détecté : {what}"), format!("detected content: {what}")))
            }
            (None, None) => (self.decision.preset, tr!("en attente de son", "waiting for sound").into()),
        };
        self.decision = AutoDecision {
            preset,
            reason,
            app: self.last_app.as_ref().map(|a| a.exe.clone()),
            decided_by_app,
            content,
        };
        &self.decision
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(exe: &str, path: &str, fullscreen: bool) -> ForegroundApp {
        ForegroundApp { exe: exe.into(), path: path.into(), fullscreen }
    }

    #[test]
    fn main_sound_source_picks_the_preset() {
        let mut cfg = Config::default();
        let preset =
            |cfg: &Config, front: &ForegroundApp, src: Option<&str>| from_apps(cfg, Some(front), src).map(|d| d.0);
        let browser = app("chrome.exe", "c:\\chrome.exe", false);
        let vlc = app("vlc.exe", "c:\\vlc.exe", false);
        let game = app("jeu.exe", "d:\\steamapps\\common\\jeu\\jeu.exe", true);

        assert_eq!(preset(&cfg, &browser, Some("airplay2win.exe")), Some(Preset::Musique));
        assert_eq!(preset(&cfg, &vlc, Some("airplay2win.exe")), Some(Preset::Musique));
        assert_eq!(preset(&cfg, &browser, Some("vlc.exe")), Some(Preset::Film));
        // Un jeu au premier plan garde la priorité ; une source inconnue laisse les autres règles.
        assert_eq!(preset(&cfg, &game, Some("airplay2win.exe")), Some(Preset::Jeu));
        assert_eq!(preset(&cfg, &vlc, Some("chrome.exe")), Some(Preset::Film));
        assert_eq!(preset(&cfg, &browser, Some("chrome.exe")), None);
        // AirPlay2Win en plein écran n'est pas un jeu.
        assert_eq!(preset(&cfg, &app("airplay2win.exe", "c:\\a.exe", true), None), Some(Preset::Musique));

        // « Ne pas tenir compte de… » vaut aussi pour les applis connues.
        cfg.ignored_apps.push("airplay2win.exe".into());
        assert_eq!(preset(&cfg, &browser, Some("airplay2win.exe")), None);
    }
}
