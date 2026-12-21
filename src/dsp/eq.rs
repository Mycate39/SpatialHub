//! Égaliseur 3 bandes : plateau grave, cloche médium, plateau aigu.
//!
//! Les gains suivent les consignes par petits pas à chaque bloc (pas de « clics » quand on bouge
//! un curseur) et les coefficients sont recalculés sans perdre l'état des filtres.
//! Aucune allocation : utilisable dans le fil audio.

use super::util::Biquad;

pub const LOW_HZ: f32 = 120.0;
pub const MID_HZ: f32 = 1000.0;
pub const MID_Q: f32 = 0.8;
pub const HIGH_HZ: f32 = 6000.0;
/// Débattement de chaque bande, en dB.
pub const RANGE_DB: f32 = 12.0;
/// Pas maximal par bloc pendant un réglage (~0,3 dB tous les 5 ms).
const STEP_DB: f32 = 0.3;
const MAX_CH: usize = 8;

pub struct Eq3 {
    fs: f32,
    /// Gains réellement appliqués (graves, médiums, aigus).
    gains: [f32; 3],
    filters: [[Biquad; 3]; MAX_CH],
}

impl Eq3 {
    pub fn new(fs: f32) -> Self {
        Self { fs, gains: [0.0; 3], filters: [[Biquad::identity(); 3]; MAX_CH] }
    }

    fn design(&self, band: usize, gain: f32) -> Biquad {
        match band {
            0 => Biquad::low_shelf(self.fs, LOW_HZ, gain),
            1 => Biquad::peaking(self.fs, MID_HZ, MID_Q, gain),
            _ => Biquad::high_shelf(self.fs, HIGH_HZ, gain),
        }
    }

    /// Rapproche les gains appliqués des consignes ; recalcule les filtres qui ont bougé.
    pub fn set_targets(&mut self, targets: [f32; 3]) {
        for band in 0..3 {
            let target = targets[band].clamp(-RANGE_DB, RANGE_DB);
            let cur = self.gains[band];
            if (target - cur).abs() < 1e-3 {
                continue;
            }
            let next = cur + (target - cur).clamp(-STEP_DB, STEP_DB);
            self.gains[band] = next;
            let design = self.design(band, next);
            for ch in self.filters.iter_mut() {
                ch[band].set_coefficients(&design);
            }
        }
    }

    /// Vrai quand toutes les bandes sont à plat (on peut sauter le traitement).
    pub fn is_flat(&self) -> bool {
        self.gains.iter().all(|g| g.abs() < 1e-3)
    }

    /// Filtre un canal en place.
    pub fn process(&mut self, ch: usize, buf: &mut [f32]) {
        if self.is_flat() || ch >= MAX_CH {
            return;
        }
        let [a, b, c] = &mut self.filters[ch];
        for v in buf.iter_mut() {
            *v = c.process(b.process(a.process(*v)));
        }
    }

    /// Filtre un échantillon d'un canal (pour les flux entrelacés).
    #[inline]
    pub fn process_sample(&mut self, ch: usize, x: f32) -> f32 {
        if ch >= MAX_CH {
            return x;
        }
        let [a, b, c] = &mut self.filters[ch];
        c.process(b.process(a.process(x)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Gain en dB d'une sinusoïde de fréquence `f` après passage dans l'égaliseur.
    fn gain_at(eq: &mut Eq3, f: f32) -> f32 {
        let fs = 48000.0;
        let n = 48000;
        let mut buf: Vec<f32> = (0..n).map(|i| (2.0 * std::f32::consts::PI * f * i as f32 / fs).sin()).collect();
        eq.process(0, &mut buf);
        let rms = |s: &[f32]| (s.iter().map(|v| v * v).sum::<f32>() / s.len() as f32).sqrt();
        20.0 * (rms(&buf[n / 2..]) / (0.5f32).sqrt()).log10()
    }

    fn settled(targets: [f32; 3]) -> Eq3 {
        let mut eq = Eq3::new(48000.0);
        for _ in 0..200 {
            eq.set_targets(targets);
        }
        eq
    }

    #[test]
    fn flat_is_transparent() {
        let mut eq = settled([0.0; 3]);
        assert!(eq.is_flat());
        assert!(gain_at(&mut eq, 1000.0).abs() < 0.01);
    }

    #[test]
    fn bands_act_where_expected() {
        let mut eq = settled([6.0, 0.0, 0.0]);
        assert!((gain_at(&mut eq, 30.0) - 6.0).abs() < 0.5);
        assert!(gain_at(&mut eq, 5000.0).abs() < 0.5);

        let mut eq = settled([0.0, -6.0, 0.0]);
        assert!((gain_at(&mut eq, 1000.0) + 6.0).abs() < 0.3);
        assert!(gain_at(&mut eq, 50.0).abs() < 0.7);

        let mut eq = settled([0.0, 0.0, 6.0]);
        assert!((gain_at(&mut eq, 16000.0) - 6.0).abs() < 0.7);
        assert!(gain_at(&mut eq, 200.0).abs() < 0.5);
    }

    #[test]
    fn moves_gradually() {
        let mut eq = Eq3::new(48000.0);
        eq.set_targets([12.0, 0.0, 0.0]);
        assert!((eq.gains[0] - STEP_DB).abs() < 1e-6);
    }
}
