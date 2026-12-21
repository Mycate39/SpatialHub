//! Classement du contenu (Film / Musique / Jeu) à partir des mesures du fil audio.
//! Règles simples et lissées dans le temps pour éviter de changer de préréglage trop souvent.

use crate::config::Preset;
use crate::dsp::analysis::{FRAME_SECONDS, FeatureHistory};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ContentStats {
    pub surround_ratio: f32,
    pub center_ratio: f32,
    pub speech_ratio: f32,
    /// Proportion de trames nettement plus faibles que la moyenne (pauses de la parole).
    pub low_energy_ratio: f32,
    /// Attaques par seconde (tirs, impacts…).
    pub onset_rate: f32,
}

pub fn stats(h: &FeatureHistory) -> Option<ContentStats> {
    let f = &h.frames;
    if f.len() < 10 {
        return None;
    }
    let n = f.len() as f32;
    let sum = |g: fn(&crate::dsp::analysis::FrameFeat) -> f32| f.iter().map(g).sum::<f32>();
    let total = sum(|x| x.total);
    let mean = total / n;
    if mean < 1e-6 {
        return None; // silence
    }
    let dialog = sum(|x| x.dialog).max(1e-12);
    let low = f.iter().filter(|x| x.total < 0.5 * mean).count() as f32;
    let mut onsets = 0;
    for w in f.windows(2) {
        if w[1].total > 4.0 * w[0].total && w[1].total > 0.3 * mean {
            onsets += 1;
        }
    }
    Some(ContentStats {
        surround_ratio: sum(|x| x.surround) / total,
        center_ratio: sum(|x| x.center) / total,
        speech_ratio: sum(|x| x.speech) / dialog,
        low_energy_ratio: low / n,
        onset_rate: onsets as f32 / (n * FRAME_SECONDS),
    })
}

pub fn classify(s: &ContentStats, has_center: bool, has_surround: bool) -> Preset {
    let surround_active = has_surround && s.surround_ratio > 0.04;
    let speechy = s.speech_ratio > 0.6 && s.low_energy_ratio > 0.25;
    if surround_active {
        if s.onset_rate > 2.5 && !(s.center_ratio > 0.3 && speechy) { Preset::Jeu } else { Preset::Film }
    } else if speechy || (has_center && s.center_ratio > 0.35) {
        Preset::Film
    } else {
        Preset::Musique
    }
}

/// Vote glissant : il faut plusieurs secondes de contenu cohérent pour changer d'avis.
pub struct ContentClassifier {
    votes: [f32; 3],
    current: Option<Preset>,
    last_serial: u64,
    pub last_stats: Option<ContentStats>,
}

impl Default for ContentClassifier {
    fn default() -> Self {
        Self { votes: [0.0; 3], current: None, last_serial: 0, last_stats: None }
    }
}

fn idx(p: Preset) -> usize {
    match p {
        Preset::Film => 0,
        Preset::Musique => 1,
        Preset::Jeu => 2,
    }
}

impl ContentClassifier {
    pub fn update(&mut self, h: &FeatureHistory) -> Option<Preset> {
        if h.serial == self.last_serial {
            return self.current;
        }
        self.last_serial = h.serial;
        let Some(s) = stats(h) else {
            return self.current;
        };
        self.last_stats = Some(s);
        let instant = classify(&s, h.has_center, h.has_surround);
        for v in self.votes.iter_mut() {
            *v *= 0.9;
        }
        self.votes[idx(instant)] += 1.0;
        let (best, score) = Preset::ALL
            .iter()
            .map(|p| (*p, self.votes[idx(*p)]))
            .fold((Preset::Film, f32::MIN), |a, b| if b.1 > a.1 { b } else { a });
        match self.current {
            None if score > 4.0 => self.current = Some(best),
            Some(cur) if best != cur && score > self.votes[idx(cur)] + 3.0 => self.current = Some(best),
            _ => {}
        }
        self.current
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::analysis::FrameFeat;

    fn history(make: impl Fn(usize) -> FrameFeat, has_center: bool, has_surround: bool, serial: u64) -> FeatureHistory {
        FeatureHistory { frames: (0..100).map(make).collect(), has_center, has_surround, serial }
    }

    #[test]
    fn steady_stereo_is_music() {
        let h = history(
            |_| FrameFeat { total: 0.1, mid: 0.04, side: 0.01, dialog: 0.04, speech: 0.015, ..Default::default() },
            true,
            true,
            1,
        );
        let s = stats(&h).unwrap();
        assert_eq!(classify(&s, true, true), Preset::Musique);
    }

    #[test]
    fn dialogue_with_pauses_is_film() {
        let h = history(
            |i| {
                let e = if i % 5 < 2 { 0.001 } else { 0.1 };
                FrameFeat { total: e, center: e * 0.6, dialog: e * 0.6, speech: e * 0.5, ..Default::default() }
            },
            true,
            true,
            1,
        );
        let s = stats(&h).unwrap();
        assert_eq!(classify(&s, true, true), Preset::Film);
    }

    #[test]
    fn surround_with_impacts_is_game() {
        let h = history(
            |i| {
                let e = if i % 6 == 0 { 0.4 } else { 0.02 };
                FrameFeat {
                    total: e,
                    surround: e * 0.4,
                    center: e * 0.1,
                    dialog: e * 0.1,
                    speech: e * 0.03,
                    ..Default::default()
                }
            },
            true,
            true,
            1,
        );
        let s = stats(&h).unwrap();
        assert_eq!(classify(&s, true, true), Preset::Jeu);
    }

    #[test]
    fn classifier_needs_consistency() {
        let mut c = ContentClassifier::default();
        let mk = |serial| {
            history(
                |_| FrameFeat { total: 0.1, mid: 0.04, dialog: 0.04, speech: 0.01, ..Default::default() },
                false,
                false,
                serial,
            )
        };
        assert_eq!(c.update(&mk(1)), None);
        for s in 2..10 {
            c.update(&mk(s));
        }
        assert_eq!(c.update(&mk(10)), Some(Preset::Musique));
    }
}
