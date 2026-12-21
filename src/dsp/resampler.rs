//! Rééchantillonneur à rapport variable (sinc fenêtré polyphasé).
//! Sert à compenser la dérive d'horloge entre le câble virtuel et la vraie carte son,
//! et à convertir la fréquence si la sortie n'accepte pas celle de l'entrée.

use super::util::{blackman, sinc};

const HALF: usize = 16;
const TAPS: usize = 2 * HALF;
const PHASES: usize = 128;

pub struct Resampler {
    ch: usize,
    buf: Vec<f32>,
    /// Position de lecture (en trames) dans `buf`.
    pos: f64,
    table: Vec<f32>,
    coefs: [f32; TAPS],
}

impl Resampler {
    /// `base_ratio` = fréquence d'entrée / fréquence de sortie.
    pub fn new(channels: usize, base_ratio: f64) -> Self {
        let cut = (0.95 * (1.0 / base_ratio).min(1.0)) as f32;
        let mut table = vec![0.0; (PHASES + 1) * TAPS];
        for p in 0..=PHASES {
            let frac = p as f32 / PHASES as f32;
            let row = &mut table[p * TAPS..(p + 1) * TAPS];
            for (t, c) in row.iter_mut().enumerate() {
                let x = t as f32 - (HALF as f32 - 1.0) - frac;
                *c = cut * sinc(cut * x) * blackman(x / HALF as f32);
            }
            let s: f32 = row.iter().sum();
            row.iter_mut().for_each(|c| *c /= s);
        }
        let mut r = Self { ch: channels, buf: Vec::new(), pos: 0.0, table, coefs: [0.0; TAPS] };
        r.reset();
        r
    }

    pub fn reset(&mut self) {
        self.buf.clear();
        self.buf.resize(HALF * self.ch, 0.0);
        self.pos = HALF as f64;
    }

    fn frames(&self) -> usize {
        self.buf.len() / self.ch
    }

    /// Trames d'entrée disponibles et non encore consommées.
    pub fn available(&self) -> f64 {
        (self.frames() as f64 - self.pos - HALF as f64).max(0.0)
    }

    pub fn push(&mut self, data: &[f32]) {
        self.buf.extend_from_slice(data);
    }

    /// Jette `n` trames d'entrée (resynchronisation après un retard excessif).
    pub fn skip(&mut self, n: usize) {
        self.pos += n as f64;
        self.compact();
    }

    pub fn can_produce(&self, n: usize, ratio: f64) -> bool {
        let last = self.pos + (n.saturating_sub(1)) as f64 * ratio;
        (last.floor() as usize) + HALF < self.frames()
    }

    /// Produit `n` trames entrelacées dans `out`. Appeler `can_produce` d'abord.
    pub fn produce(&mut self, out: &mut [f32], n: usize, ratio: f64) {
        let ch = self.ch;
        for o in 0..n {
            let i = self.pos.floor() as usize;
            let frac = (self.pos - i as f64) as f32;
            let ph = frac * PHASES as f32;
            let p0 = (ph as usize).min(PHASES - 1);
            let pf = ph - p0 as f32;
            let r0 = &self.table[p0 * TAPS..(p0 + 1) * TAPS];
            let r1 = &self.table[(p0 + 1) * TAPS..(p0 + 2) * TAPS];
            for t in 0..TAPS {
                self.coefs[t] = r0[t] + (r1[t] - r0[t]) * pf;
            }
            let base = i + 1 - HALF;
            for c in 0..ch {
                let mut acc = 0.0;
                for t in 0..TAPS {
                    acc += self.coefs[t] * self.buf[(base + t) * ch + c];
                }
                out[o * ch + c] = acc;
            }
            self.pos += ratio;
        }
        self.compact();
    }

    /// Libère les trames consommées en gardant l'historique nécessaire au filtre.
    fn compact(&mut self) {
        let keep_from = (self.pos.floor() as usize).saturating_sub(HALF);
        let keep_from = keep_from.min(self.frames());
        if keep_from > 4096 || (keep_from > 0 && keep_from * 2 > self.frames()) {
            self.buf.drain(..keep_from * self.ch);
            self.pos -= keep_from as f64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unity_ratio_is_delay_free_passthrough() {
        let mut r = Resampler::new(2, 1.0);
        let input: Vec<f32> = (0..2000).map(|n| ((n / 2) as f32 * 0.01).sin()).collect();
        r.push(&input);
        let mut out = vec![0.0; 900 * 2];
        assert!(r.can_produce(900, 1.0));
        r.produce(&mut out, 900, 1.0);
        // Au rapport 1, la sortie n est exactement l'entrée n.
        for n in 100..900 {
            let expected = input[n * 2];
            assert!((out[n * 2] - expected).abs() < 1e-3, "n={n}");
        }
    }

    #[test]
    fn ratio_consumes_expected_input() {
        let mut r = Resampler::new(1, 1.0);
        r.push(&vec![0.5; 10000]);
        let before = r.available();
        let mut out = vec![0.0; 1000];
        r.produce(&mut out, 1000, 1.01);
        let used = before - r.available();
        assert!((used - 1010.0).abs() < 1.0, "{used}");
    }
}
