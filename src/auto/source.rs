//! Application d'où vient principalement le son : à chaque mesure, la plus forte « gagne » ; celle
//! qui gagne la plupart du temps sur quelques secondes est retenue. Un bruit bref (notification),
//! même fort, ne suffit donc pas.

use std::collections::HashMap;

/// Mémoire du vote, en secondes : une nouvelle appli l'emporte au bout de 3 s environ.
const MEMORY_S: f32 = 3.0;
/// Part des votes nécessaire pour être « l'appli principale ».
const MAJORITY: f32 = 0.6;
/// En dessous (-60 dB), l'appli est considérée silencieuse.
const SILENCE: f32 = 0.001;

#[derive(Default)]
pub struct SourceVote {
    votes: HashMap<String, f32>,
    main: Option<String>,
}

impl SourceVote {
    /// `levels` : niveau crête de chaque session audio (nom d'exécutable, 0 à 1) ; `dt` : secondes
    /// depuis la mesure précédente. Pendant un silence, rien ne change (pause entre deux morceaux).
    pub fn update(&mut self, levels: &[(String, f32)], dt: f32) {
        let mut loudest: Option<&(String, f32)> = None;
        for l in levels.iter().filter(|l| l.1 > SILENCE) {
            if loudest.is_none_or(|b| l.1 > b.1) {
                loudest = Some(l);
            }
        }
        let Some((exe, _)) = loudest else { return };
        let k = 1.0 - (-dt / MEMORY_S).exp();
        for v in self.votes.values_mut() {
            *v *= 1.0 - k;
        }
        self.votes.retain(|_, v| *v > 0.001);
        let v = self.votes.entry(exe.clone()).or_insert(0.0);
        *v += k;
        if *v > MAJORITY && self.main.as_ref() != Some(exe) {
            self.main = Some(exe.clone());
        }
    }

    /// Oublie les applications qui n'ont plus de session audio.
    pub fn retain(&mut self, present: impl Fn(&str) -> bool) {
        self.votes.retain(|e, _| present(e));
        if self.main.as_deref().is_some_and(|e| !present(e)) {
            self.main = None;
        }
    }

    pub fn main(&self) -> Option<&str> {
        self.main.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play(v: &mut SourceVote, levels: &[(&str, f32)], seconds: f32) {
        let l: Vec<(String, f32)> = levels.iter().map(|(e, x)| (e.to_string(), *x)).collect();
        for _ in 0..(seconds * 10.0) as usize {
            v.update(&l, 0.1);
        }
    }

    #[test]
    fn main_app_is_the_loudest_most_of_the_time() {
        let mut v = SourceVote::default();
        play(&mut v, &[("airplay2win.exe", 0.3), ("chrome.exe", 0.02)], 1.0);
        assert_eq!(v.main(), None, "trop tôt");
        play(&mut v, &[("airplay2win.exe", 0.3), ("chrome.exe", 0.02)], 3.0);
        assert_eq!(v.main(), Some("airplay2win.exe"));
        // Notification brève et forte, puis pause entre deux morceaux : rien ne change.
        play(&mut v, &[("airplay2win.exe", 0.1), ("discord.exe", 0.9)], 0.8);
        play(&mut v, &[("airplay2win.exe", 0.0)], 60.0);
        assert_eq!(v.main(), Some("airplay2win.exe"));
        // Une vidéo prend le relais.
        play(&mut v, &[("airplay2win.exe", 0.0), ("chrome.exe", 0.2)], 4.0);
        assert_eq!(v.main(), Some("chrome.exe"));
        v.retain(|e| e != "chrome.exe");
        assert_eq!(v.main(), None);
    }
}
