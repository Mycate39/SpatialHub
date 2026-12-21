//! Réverbération tardive : réseau de lignes à retard bouclées (FDN) à 8 lignes,
//! matrice de Hadamard, amortissement des aigus dans chaque boucle.

const DELAYS_MS: [f32; 8] = [29.7, 37.1, 41.1, 43.7, 53.3, 59.9, 67.7, 73.1];

pub struct Fdn {
    fs: f32,
    lines: [Vec<f32>; 8],
    idx: [usize; 8],
    gains: [f32; 8],
    lp_state: [f32; 8],
    lp_coef: f32,
    predelay: Vec<f32>,
    pd_idx: usize,
    rt60: f32,
}

impl Fdn {
    pub fn new(fs: f32, predelay_ms: f32) -> Self {
        let lines = DELAYS_MS.map(|ms| vec![0.0; ((ms * 0.001 * fs) as usize).max(1)]);
        let pd = ((predelay_ms * 0.001 * fs) as usize).max(1);
        let mut f = Self {
            fs,
            lines,
            idx: [0; 8],
            gains: [0.0; 8],
            lp_state: [0.0; 8],
            lp_coef: 1.0 - (-2.0 * std::f32::consts::PI * 5500.0 / fs).exp(),
            predelay: vec![0.0; pd],
            pd_idx: 0,
            rt60: -1.0,
        };
        f.set_rt60(0.4);
        f
    }

    pub fn set_rt60(&mut self, rt60: f32) {
        let rt60 = rt60.max(0.05);
        if (rt60 - self.rt60).abs() < 1e-3 {
            return;
        }
        self.rt60 = rt60;
        for i in 0..8 {
            let len = self.lines[i].len() as f32;
            self.gains[i] = 10f32.powf(-3.0 * len / (rt60 * self.fs));
        }
    }

    #[inline]
    pub fn process(&mut self, input: f32) -> (f32, f32) {
        let x = self.predelay[self.pd_idx];
        self.predelay[self.pd_idx] = input;
        self.pd_idx = (self.pd_idx + 1) % self.predelay.len();

        let mut o = [0.0f32; 8];
        for i in 0..8 {
            o[i] = self.lines[i][self.idx[i]];
        }
        let mut v = [0.0f32; 8];
        for i in 0..8 {
            self.lp_state[i] += self.lp_coef * (o[i] - self.lp_state[i]);
            v[i] = self.lp_state[i] * self.gains[i];
        }
        hadamard8(&mut v);
        const SIGNS: [f32; 8] = [1.0, -1.0, 1.0, 1.0, -1.0, 1.0, -1.0, -1.0];
        for i in 0..8 {
            self.lines[i][self.idx[i]] = v[i] + x * SIGNS[i] * 0.35;
            self.idx[i] = (self.idx[i] + 1) % self.lines[i].len();
        }
        let l = (o[0] - o[2] + o[4] - o[6]) * 0.5;
        let r = (o[1] - o[3] + o[5] - o[7]) * 0.5;
        (l, r)
    }
}

/// Transformée de Hadamard rapide normalisée (orthogonale).
#[inline]
fn hadamard8(v: &mut [f32; 8]) {
    let mut h = 1;
    while h < 8 {
        let mut i = 0;
        while i < 8 {
            for j in i..i + h {
                let (a, b) = (v[j], v[j + h]);
                v[j] = a + b;
                v[j + h] = a - b;
            }
            i += 2 * h;
        }
        h *= 2;
    }
    let s = 1.0 / 8f32.sqrt();
    v.iter_mut().for_each(|x| *x *= s);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_decays() {
        let mut f = Fdn::new(48000.0, 10.0);
        f.set_rt60(0.3);
        let mut early = 0.0;
        let mut late = 0.0;
        for n in 0..48000 {
            let (l, r) = f.process(if n == 0 { 1.0 } else { 0.0 });
            if (2400..7200).contains(&n) {
                early += l * l + r * r;
            }
            if n > 40000 {
                late += l * l + r * r;
            }
        }
        assert!(early > 0.0);
        assert!(late < early * 1e-4, "early {early} late {late}");
    }
}
