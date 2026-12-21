//! Réglage automatique : choisit le préréglage selon l'application au premier plan,
//! puis selon le contenu sonore quand l'application ne suffit pas.

pub mod content;
pub mod foreground;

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

/// Préréglage imposé par l'application, s'il y en a un.
pub fn app_preset(cfg: &Config, app: &ForegroundApp) -> Option<(Preset, String)> {
    if let Some(rule) = cfg.app_rules.iter().find(|r| r.exe.eq_ignore_ascii_case(&app.exe)) {
        return Some((rule.preset, app.exe.clone()));
    }
    if NEUTRAL_APPS.contains(&app.exe.as_str()) || cfg.ignored_apps.iter().any(|e| e.eq_ignore_ascii_case(&app.exe)) {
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
    pub fn tick(&mut self, cfg: &Config, features: &SharedFeatures) -> &AutoDecision {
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

        let from_app = self.last_app.as_ref().and_then(|a| app_preset(cfg, a).map(|r| (r, a.exe.clone())));
        let decided_by_app = from_app.as_ref().map(|(_, exe)| exe.clone());
        let (preset, reason) = match (from_app, content) {
            (Some(((p, why), _)), _) => (p, tr!(format!("application : {why}"), format!("app: {why}"))),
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
