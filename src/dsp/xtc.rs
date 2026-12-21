//! Annulation de diaphonie (crosstalk cancellation) pour enceintes, structure récursive
//! d'Atal-Schroeder limitée à la bande 250 Hz – 6 kHz pour rester naturelle :
//!   yL = xL − g·F(yR retardé), yR = xR − g·F(yL retardé)

use super::hrtf::{HEAD_RADIUS, SPEED_OF_SOUND};
use super::util::Biquad;

pub struct Xtc {
    hist_l: Vec<f32>,
    hist_r: Vec<f32>,
    pos: usize,
    filt_l: [Biquad; 2],
    filt_r: [Biquad; 2],
    gain: f32,
    target: f32,
}

impl Xtc {
    /// `speaker_deg` : demi-angle des enceintes (30° typique).
    pub fn new(fs: f32, speaker_deg: f32) -> Self {
        let th = speaker_deg.to_radians();
        // Différence de trajet entre les deux oreilles (formule de Woodworth).
        let dt = HEAD_RADIUS / SPEED_OF_SOUND * (th + th.sin());
        let delay = (dt * fs).round().max(1.0) as usize;
        let mk = || [Biquad::highpass(fs, 250.0, 0.707), Biquad::lowpass(fs, 6000.0, 0.707)];
        Self {
            hist_l: vec![0.0; delay + 1],
            hist_r: vec![0.0; delay + 1],
            pos: 0,
            filt_l: mk(),
            filt_r: mk(),
            gain: 0.0,
            target: 0.0,
        }
    }

    /// Force de l'effet, 0..1 (limitée à 0.8 pour la stabilité).
    pub fn set_strength(&mut self, s: f32) {
        self.target = s.clamp(0.0, 1.0) * 0.8;
    }

    pub fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let n = self.hist_l.len();
        for i in 0..l.len() {
            self.gain += (self.target - self.gain) * 0.001;
            let read = (self.pos + 1) % n; // retard de `delay` échantillons
            let t = self.filt_l[0].process(self.hist_r[read]);
            let fr = self.filt_l[1].process(t);
            let t = self.filt_r[0].process(self.hist_l[read]);
            let fl = self.filt_r[1].process(t);
            let yl = l[i] - self.gain * fr;
            let yr = r[i] - self.gain * fl;
            self.hist_l[self.pos] = yl;
            self.hist_r[self.pos] = yr;
            self.pos = read;
            l[i] = yl;
            r[i] = yr;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stays_bounded() {
        let mut x = Xtc::new(48000.0, 30.0);
        x.set_strength(1.0);
        let mut peak = 0.0f32;
        for n in 0..48000 {
            let v = ((n as f32) * 0.05).sin();
            let mut l = [v];
            let mut r = [-v];
            x.process(&mut l, &mut r);
            peak = peak.max(l[0].abs()).max(r[0].abs());
        }
        assert!(peak.is_finite() && peak < 10.0, "{peak}");
    }
}
