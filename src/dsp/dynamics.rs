//! Gestion du niveau : limiteur à anticipation (pas de saturation) et compensation de
//! sonie (le volume ne saute pas quand on active l'effet ou qu'on change de préréglage).

use super::util::Biquad;
use std::f32::consts::FRAC_1_SQRT_2;

/// Limiteur crête stéréo lié, à anticipation. Retard = `lookahead - 1` échantillons.
pub struct Limiter {
    la: usize,
    ceiling: f32,
    delay_l: Vec<f32>,
    delay_r: Vec<f32>,
    greq: Vec<f32>,
    avg: Vec<f32>,
    avg_sum: f64,
    pos: usize,
    release: f32,
    r: f32,
    /// Réduction de gain maximale du dernier bloc (pour l'affichage).
    pub last_reduction: f32,
}

impl Limiter {
    pub fn new(fs: f32, ceiling_db: f32) -> Self {
        Self::with_times(fs, ceiling_db, 0.0015, 0.12)
    }

    pub fn with_times(fs: f32, ceiling_db: f32, lookahead_s: f32, release_s: f32) -> Self {
        let la = ((lookahead_s * fs) as usize).max(8);
        Self {
            la,
            ceiling: 10f32.powf(ceiling_db / 20.0),
            delay_l: vec![0.0; la],
            delay_r: vec![0.0; la],
            greq: vec![1.0; la],
            avg: vec![1.0; la],
            avg_sum: la as f64,
            pos: 0,
            release: 1.0 - (-1.0 / (release_s * fs)).exp(),
            r: 1.0,
            last_reduction: 1.0,
        }
    }

    pub fn latency(&self) -> usize {
        self.la - 1
    }

    pub fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let mut min_g = 1.0f32;
        for i in 0..l.len() {
            let peak = l[i].abs().max(r[i].abs());
            let g = if peak > self.ceiling { self.ceiling / peak } else { 1.0 };
            self.greq[self.pos] = g;
            let m = self.greq.iter().fold(1.0f32, |a, b| a.min(*b));
            self.r = if m < self.r { m } else { self.r + (m - self.r) * self.release };
            self.avg_sum += (self.r - self.avg[self.pos]) as f64;
            self.avg[self.pos] = self.r;
            let gain = (self.avg_sum / self.la as f64) as f32;

            let read = (self.pos + 1) % self.la;
            self.delay_l[self.pos] = l[i];
            self.delay_r[self.pos] = r[i];
            l[i] = (self.delay_l[read] * gain).clamp(-1.0, 1.0);
            r[i] = (self.delay_r[read] * gain).clamp(-1.0, 1.0);
            self.pos = read;
            min_g = min_g.min(gain);
        }
        // Recalage périodique de la somme glissante (erreurs d'arrondi).
        self.avg_sum = self.avg.iter().map(|v| *v as f64).sum();
        self.last_reduction = min_g;
    }
}

/// Limiteur des graves seuls : les basses (sous ~150 Hz, filtres Linkwitz-Riley 4 dont la somme
/// est plate) sont tenues sous `ceiling_db`, le reste passe intact (retardé d'autant). Sans lui,
/// chaque coup de basse fait travailler le limiteur général, qui baisse alors tout le son, aigus
/// compris (effet de « pompage »), surtout avec les graves poussés à l'égaliseur.
pub struct BassLimiter {
    lp: [[Biquad; 2]; 2],
    hp: [[Biquad; 2]; 2],
    lim: Limiter,
    low: [Vec<f32>; 2],
    delay: [Vec<f32>; 2],
    pos: usize,
}

pub const BASS_SPLIT_HZ: f32 = 150.0;

impl BassLimiter {
    pub fn new(fs: f32, block: usize, ceiling_db: f32) -> Self {
        let lp = Biquad::lowpass(fs, BASS_SPLIT_HZ, FRAC_1_SQRT_2);
        let hp = Biquad::highpass(fs, BASS_SPLIT_HZ, FRAC_1_SQRT_2);
        // Anticipation et relâchement lents : le gain ne bouge pas au rythme d'une période de basse
        // (sinon la basse « grésille »).
        let lim = Limiter::with_times(fs, ceiling_db, 0.008, 0.2);
        let d = lim.latency(); // >= 7 (anticipation d'au moins 8 échantillons)
        Self {
            lp: [[lp; 2]; 2],
            hp: [[hp; 2]; 2],
            lim,
            low: [vec![0.0; block], vec![0.0; block]],
            delay: [vec![0.0; d], vec![0.0; d]],
            pos: 0,
        }
    }

    pub fn latency(&self) -> usize {
        self.lim.latency()
    }

    pub fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        let n = l.len();
        for (ch, buf) in [&mut *l, &mut *r].into_iter().enumerate() {
            let low = &mut self.low[ch][..n];
            let [lp0, lp1] = &mut self.lp[ch];
            let [hp0, hp1] = &mut self.hp[ch];
            for (i, x) in buf.iter_mut().enumerate() {
                let v = *x;
                low[i] = lp1.process(lp0.process(v));
                *x = hp1.process(hp0.process(v));
            }
        }
        let [low_l, low_r] = &mut self.low;
        self.lim.process(&mut low_l[..n], &mut low_r[..n]);
        let d = self.delay[0].len();
        let mut pos = self.pos;
        for i in 0..n {
            let (hl, hr) = (self.delay[0][pos], self.delay[1][pos]);
            self.delay[0][pos] = l[i];
            self.delay[1][pos] = r[i];
            l[i] = hl + self.low[0][i];
            r[i] = hr + self.low[1][i];
            pos = (pos + 1) % d;
        }
        self.pos = pos;
    }
}

/// Aligne la sonie du signal traité sur celle du signal d'origine (±6 dB maximum).
pub struct LoudnessMatcher {
    coef: f32,
    e_ref: f32,
    e_out: f32,
    gain: f32,
}

impl LoudnessMatcher {
    pub fn new(fs: f32, block: usize) -> Self {
        let tau = 2.5;
        Self { coef: 1.0 - (-(block as f32) / (tau * fs)).exp(), e_ref: 0.0, e_out: 0.0, gain: 1.0 }
    }

    /// Applique le gain à `l`/`r` (signal traité) en se basant sur `ref_l`/`ref_r`.
    pub fn process(&mut self, ref_l: &[f32], ref_r: &[f32], l: &mut [f32], r: &mut [f32], enabled: bool) {
        let n = l.len() as f32;
        let er = ref_l.iter().chain(ref_r.iter()).map(|v| v * v).sum::<f32>() / n;
        let eo = l.iter().chain(r.iter()).map(|v| v * v).sum::<f32>() / n;
        // Seuil : on ne s'adapte pas pendant les silences.
        if er > 1e-7 {
            self.e_ref += self.coef * (er - self.e_ref);
            self.e_out += self.coef * (eo - self.e_out);
        }
        let target = if enabled && self.e_out > 1e-9 && self.e_ref > 1e-9 {
            (self.e_ref / self.e_out).sqrt().clamp(0.5, 2.0)
        } else {
            1.0
        };
        let start = self.gain;
        let step = (target - start) * 0.05;
        let end = start + step;
        for i in 0..l.len() {
            let g = start + (end - start) * (i as f32 / n);
            l[i] *= g;
            r[i] *= g;
        }
        self.gain = end;
    }

    pub fn gain(&self) -> f32 {
        self.gain
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limiter_respects_ceiling() {
        let mut lim = Limiter::new(48000.0, -1.0);
        let ceiling = 10f32.powf(-1.0 / 20.0);
        let mut l: Vec<f32> = (0..4800).map(|n| 3.0 * (n as f32 * 0.03).sin()).collect();
        let mut r = l.clone();
        lim.process(&mut l, &mut r);
        assert!(l.iter().all(|v| v.abs() <= ceiling + 1e-4));
    }

    #[test]
    fn bass_limiter_keeps_treble_and_tames_bass() {
        let fs = 48000.0;
        let block = 480;
        let mut bl = BassLimiter::new(fs, block, -4.0);
        let tone = |f: f32, a: f32, n: usize| -> Vec<f32> {
            (0..n).map(|i| a * (std::f32::consts::TAU * f * i as f32 / fs).sin()).collect()
        };
        let rms = |v: &[f32]| (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt();
        // Aigu fort : intact (somme des deux bandes plate).
        let mut l = tone(4000.0, 0.9, 9600);
        let mut r = l.clone();
        for (cl, cr) in l.chunks_mut(block).zip(r.chunks_mut(block)) {
            bl.process(cl, cr);
        }
        let g = rms(&l[4800..]) / (0.9 / 2f32.sqrt());
        assert!((g - 1.0).abs() < 0.03, "aigu : gain {g}");
        // Grave trop fort : ramené sous le plafond.
        let ceiling = 10f32.powf(-4.0 / 20.0);
        let mut l = tone(50.0, 1.5, 48000);
        let mut r = l.clone();
        for (cl, cr) in l.chunks_mut(block).zip(r.chunks_mut(block)) {
            bl.process(cl, cr);
        }
        let peak = l[24000..].iter().fold(0.0f32, |a, b| a.max(b.abs()));
        assert!(peak < ceiling * 1.1, "grave : crête {peak}");
    }

    #[test]
    fn limiter_passes_quiet_signal() {
        let mut lim = Limiter::new(48000.0, -1.0);
        let input: Vec<f32> = (0..1000).map(|n| 0.3 * (n as f32 * 0.03).sin()).collect();
        let mut l = input.clone();
        let mut r = input.clone();
        lim.process(&mut l, &mut r);
        let d = lim.latency();
        for n in d..1000 {
            assert!((l[n] - input[n - d]).abs() < 1e-5);
        }
    }
}
