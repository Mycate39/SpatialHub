//! Petites briques DSP partagées : biquads, sinc fenêtré, convolution FFT.

use realfft::RealFftPlanner;
use std::f32::consts::PI;

/// Filtre biquad (forme directe transposée II), formules du « Audio EQ Cookbook » (RBJ).
#[derive(Clone, Copy, Debug)]
pub struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Default for Biquad {
    fn default() -> Self {
        Self::identity()
    }
}

impl Biquad {
    pub fn identity() -> Self {
        Self { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0, z1: 0.0, z2: 0.0 }
    }

    fn from_raw(b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) -> Self {
        Self { b0: b0 / a0, b1: b1 / a0, b2: b2 / a0, a1: a1 / a0, a2: a2 / a0, z1: 0.0, z2: 0.0 }
    }

    fn w0(fs: f32, f0: f32) -> (f32, f32) {
        let w0 = 2.0 * PI * (f0 / fs).clamp(1e-5, 0.499);
        (w0.cos(), w0.sin())
    }

    pub fn lowpass(fs: f32, f0: f32, q: f32) -> Self {
        let (c, s) = Self::w0(fs, f0);
        let alpha = s / (2.0 * q);
        Self::from_raw((1.0 - c) / 2.0, 1.0 - c, (1.0 - c) / 2.0, 1.0 + alpha, -2.0 * c, 1.0 - alpha)
    }

    pub fn highpass(fs: f32, f0: f32, q: f32) -> Self {
        let (c, s) = Self::w0(fs, f0);
        let alpha = s / (2.0 * q);
        Self::from_raw((1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0, 1.0 + alpha, -2.0 * c, 1.0 - alpha)
    }

    /// Plateau grave (pente S = 1).
    pub fn low_shelf(fs: f32, f0: f32, gain_db: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let (c, s) = Self::w0(fs, f0);
        let alpha = s / 2.0 * 2f32.sqrt();
        let sa = 2.0 * a.sqrt() * alpha;
        Self::from_raw(
            a * ((a + 1.0) - (a - 1.0) * c + sa),
            2.0 * a * ((a - 1.0) - (a + 1.0) * c),
            a * ((a + 1.0) - (a - 1.0) * c - sa),
            (a + 1.0) + (a - 1.0) * c + sa,
            -2.0 * ((a - 1.0) + (a + 1.0) * c),
            (a + 1.0) + (a - 1.0) * c - sa,
        )
    }

    /// Cloche (égaliseur paramétrique).
    pub fn peaking(fs: f32, f0: f32, q: f32, gain_db: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let (c, s) = Self::w0(fs, f0);
        let alpha = s / (2.0 * q);
        Self::from_raw(1.0 + alpha * a, -2.0 * c, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * c, 1.0 - alpha / a)
    }

    /// Reprend les coefficients d'un autre filtre en gardant l'état interne (réglage en direct).
    pub fn set_coefficients(&mut self, other: &Biquad) {
        self.b0 = other.b0;
        self.b1 = other.b1;
        self.b2 = other.b2;
        self.a1 = other.a1;
        self.a2 = other.a2;
    }

    /// Plateau aigu (pente S = 1).
    pub fn high_shelf(fs: f32, f0: f32, gain_db: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let (c, s) = Self::w0(fs, f0);
        let alpha = s / 2.0 * 2f32.sqrt();
        let sa = 2.0 * a.sqrt() * alpha;
        Self::from_raw(
            a * ((a + 1.0) + (a - 1.0) * c + sa),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
            a * ((a + 1.0) + (a - 1.0) * c - sa),
            (a + 1.0) - (a - 1.0) * c + sa,
            2.0 * ((a - 1.0) - (a + 1.0) * c),
            (a + 1.0) - (a - 1.0) * c - sa,
        )
    }

    #[inline]
    pub fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    pub fn process_slice(&mut self, buf: &mut [f32]) {
        for v in buf.iter_mut() {
            *v = self.process(*v);
        }
    }
}

#[inline]
pub fn sinc(x: f32) -> f32 {
    if x.abs() < 1e-6 { 1.0 } else { (PI * x).sin() / (PI * x) }
}

/// Fenêtre de Blackman sur u ∈ [-1, 1].
#[inline]
pub fn blackman(u: f32) -> f32 {
    if u.abs() >= 1.0 { 0.0 } else { 0.42 + 0.5 * (PI * u).cos() + 0.08 * (2.0 * PI * u).cos() }
}

/// Ajoute une impulsion à une position fractionnaire (sinc fenêtré, légèrement passe-bas).
pub fn add_frac_impulse(buf: &mut [f32], pos: f32, gain: f32) {
    const HALF: i32 = 12;
    const CUT: f32 = 0.92;
    let center = pos.floor() as i32;
    for k in (center - HALF + 1)..=(center + HALF) {
        if k < 0 || k as usize >= buf.len() {
            continue;
        }
        let t = k as f32 - pos;
        buf[k as usize] += gain * CUT * sinc(CUT * t) * blackman(t / HALF as f32);
    }
}

/// Convolution linéaire par FFT (utilisée hors temps réel, à la construction des filtres).
pub fn fft_convolve(a: &[f32], b: &[f32], out_len: usize) -> Vec<f32> {
    if a.is_empty() || b.is_empty() {
        return vec![0.0; out_len];
    }
    let n = (a.len() + b.len() - 1).next_power_of_two();
    let mut planner = RealFftPlanner::<f32>::new();
    let fwd = planner.plan_fft_forward(n);
    let inv = planner.plan_fft_inverse(n);
    let mut ta = vec![0.0; n];
    ta[..a.len()].copy_from_slice(a);
    let mut tb = vec![0.0; n];
    tb[..b.len()].copy_from_slice(b);
    let mut fa = fwd.make_output_vec();
    let mut fb = fwd.make_output_vec();
    fwd.process(&mut ta, &mut fa).expect("fft");
    fwd.process(&mut tb, &mut fb).expect("fft");
    for (x, y) in fa.iter_mut().zip(fb.iter()) {
        *x *= *y;
    }
    fa[0].im = 0.0;
    let last = fa.len() - 1;
    fa[last].im = 0.0;
    let mut out = vec![0.0; n];
    inv.process(&mut fa, &mut out).expect("ifft");
    let scale = 1.0 / n as f32;
    out.truncate(out_len.min(n));
    for v in out.iter_mut() {
        *v *= scale;
    }
    out.resize(out_len, 0.0);
    out
}

/// Atomique f32 (stocké en bits dans un AtomicU32) pour les paramètres temps réel.
#[derive(Debug, Default)]
pub struct AtomicF32(std::sync::atomic::AtomicU32);

impl AtomicF32 {
    pub fn new(v: f32) -> Self {
        Self(std::sync::atomic::AtomicU32::new(v.to_bits()))
    }
    pub fn get(&self) -> f32 {
        f32::from_bits(self.0.load(std::sync::atomic::Ordering::Relaxed))
    }
    pub fn set(&self, v: f32) {
        self.0.store(v.to_bits(), std::sync::atomic::Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_convolve_matches_direct() {
        let a = [1.0, 2.0, 3.0];
        let b = [0.5, -1.0];
        let c = fft_convolve(&a, &b, 4);
        let expected = [0.5, 0.0, -0.5, -3.0];
        for (x, y) in c.iter().zip(expected.iter()) {
            assert!((x - y).abs() < 1e-5, "{c:?}");
        }
    }

    #[test]
    fn frac_impulse_integer_is_delta() {
        let mut buf = vec![0.0; 64];
        add_frac_impulse(&mut buf, 20.0, 1.0);
        assert!((buf[20] - 0.92).abs() < 1e-4);
        let energy: f32 = buf.iter().map(|v| v * v).sum();
        assert!(energy > 0.85 && energy < 1.0, "{energy}");
    }
}
