//! HRTF synthétique : modèle structurel de Brown & Duda (1998).
//!
//! Chaque oreille reçoit :
//! - un retard (ITD) calculé pour une tête sphérique,
//! - un filtre d'ombre de tête du premier ordre (atténuation des aigus côté opposé),
//! - des échos de pavillon (pinna) qui créent les indices d'élévation et avant/arrière,
//! - un léger plateau aigu atténué pour les sources situées derrière.
//!
//! Aucun jeu de données externe n'est nécessaire : tout est calculé à la volée.

use super::util::{Biquad, add_frac_impulse};
use realfft::RealFftPlanner;
use realfft::num_complex::Complex;
use std::f32::consts::PI;

pub const HEAD_RADIUS: f32 = 0.0875;
pub const SPEED_OF_SOUND: f32 = 343.0;
/// Retard de base (échantillons) pour que l'impulsion fractionnaire ait du support.
pub const BASE_OFFSET: f32 = 16.0;
/// Longueur d'une HRIR courte.
pub const HRIR_LEN: usize = 192;

const PINNA_RHO: [f32; 5] = [0.5, -1.0, 0.5, -0.25, 0.25];
const PINNA_A: [f32; 5] = [1.0, 5.0, 5.0, 5.0, 5.0];
const PINNA_B: [f32; 5] = [2.0, 4.0, 7.0, 11.0, 13.0];
const PINNA_D: [f32; 5] = [1.0, 0.5, 0.5, 0.5, 0.5];
/// Les échos de pavillon du modèle d'origine sont très marqués ; on les adoucit.
const PINNA_STRENGTH: f32 = 0.45;

/// Vecteur unitaire (x devant, y droite, z haut).
pub fn unit_vector(az_deg: f32, el_deg: f32) -> (f32, f32, f32) {
    let az = az_deg.to_radians();
    let el = el_deg.to_radians();
    (el.cos() * az.cos(), el.cos() * az.sin(), el.sin())
}

/// Retard d'arrivée (secondes, ≥ 0) à une oreille pour un angle d'incidence `theta`
/// mesuré depuis l'axe de cette oreille (0 = face à l'oreille).
pub fn ear_delay(theta: f32) -> f32 {
    let a_c = HEAD_RADIUS / SPEED_OF_SOUND;
    let d = if theta < PI / 2.0 { -a_c * theta.cos() } else { a_c * (theta - PI / 2.0) };
    d + a_c
}

/// Écrit la réponse d'une oreille dans `out`, avec un décalage fractionnaire `offset` (échantillons).
pub fn ear_response(az_deg: f32, el_deg: f32, right_ear: bool, fs: f32, offset: f32, out: &mut [f32]) {
    out.iter_mut().for_each(|v| *v = 0.0);
    let (x, y, z) = unit_vector(az_deg, el_deg);
    let side = if right_ear { 1.0 } else { -1.0 };
    let theta = (y * side).clamp(-1.0, 1.0).acos();
    let start = offset + ear_delay(theta) * fs;

    // Échos de pavillon, en coordonnées interaurales-polaires.
    let lateral = y.clamp(-1.0, 1.0).asin();
    let mut polar = z.atan2(x).to_degrees();
    if polar < -90.0 {
        polar += 360.0;
    }
    let scale = fs / 44100.0;
    add_frac_impulse(out, start, 1.0);
    for k in 0..5 {
        let tau = PINNA_A[k] * (lateral / 2.0).cos() * (PINNA_D[k] * (90.0 - polar)).to_radians().sin() + PINNA_B[k];
        add_frac_impulse(out, start + tau * scale, PINNA_RHO[k] * PINNA_STRENGTH);
    }

    // Ombre de tête : H(s) = (1 + α s/(2ω0)) / (1 + s/(2ω0)), transformée bilinéaire.
    let amin = 0.1;
    let theta_min = 150f32.to_radians();
    let alpha = (1.0 + amin / 2.0) + (1.0 - amin / 2.0) * (theta / theta_min * PI).cos();
    let t = HEAD_RADIUS / (2.0 * SPEED_OF_SOUND);
    let k = 2.0 * fs;
    let (b0, b1) = (1.0 + alpha * t * k, 1.0 - alpha * t * k);
    let (a0, a1) = (1.0 + t * k, 1.0 - t * k);
    let (mut x1, mut y1) = (0.0f32, 0.0f32);
    for v in out.iter_mut() {
        let x0 = *v;
        let y0 = (b0 * x0 + b1 * x1 - a1 * y1) / a0;
        x1 = x0;
        y1 = y0;
        *v = y0;
    }

    // Sources arrière : les aigus sont masqués par le pavillon.
    let behind = (-x).max(0.0);
    if behind > 0.02 {
        let mut shelf = Biquad::high_shelf(fs, 2500.0, -6.0 * behind);
        shelf.process_slice(out);
    }
}

/// HRIR pour les deux oreilles : [gauche, droite].
pub fn hrir(az_deg: f32, el_deg: f32, fs: f32, offset: f32, len: usize) -> [Vec<f32>; 2] {
    let mut l = vec![0.0; len];
    let mut r = vec![0.0; len];
    ear_response(az_deg, el_deg, false, fs, offset, &mut l);
    ear_response(az_deg, el_deg, true, fs, offset, &mut r);
    [l, r]
}

/// Égaliseur de timbre : rend la paire avant (±`front_deg`) aussi neutre que de la stéréo
/// classique. Renvoie un FIR à phase minimale.
pub fn timbre_eq(fs: f32, front_deg: f32) -> Vec<f32> {
    const N: usize = 4096;
    let [l, r] = hrir(front_deg, 0.0, fs, BASE_OFFSET, HRIR_LEN);
    let mut planner = RealFftPlanner::<f32>::new();
    let fwd = planner.plan_fft_forward(N);
    let spec = |ir: &[f32]| {
        let mut t = vec![0.0; N];
        t[..ir.len()].copy_from_slice(ir);
        let mut o = fwd.make_output_vec();
        fwd.process(&mut t, &mut o).expect("fft");
        o
    };
    let hl = spec(&l);
    let hr = spec(&r);
    let bins = N / 2 + 1;
    // Puissance reçue par une oreille : moyenne entre un son différent dans chaque enceinte
    // (ipsi + contra s'additionnent en puissance) et un son identique au centre (ils s'additionnent
    // en amplitude). Sans ça, les voix et basses au centre gonflent vers 250 Hz.
    let power: Vec<f64> = (0..bins)
        .map(|k| {
            let incoherent = hl[k].norm_sqr() + hr[k].norm_sqr();
            let coherent = (hl[k] + hr[k]).norm_sqr() / 2.0;
            (0.5 * (incoherent + coherent)) as f64
        })
        .collect();
    // Lissage en 1/3 d'octave.
    let mut prefix = vec![0.0f64; bins + 1];
    for k in 0..bins {
        prefix[k + 1] = prefix[k] + power[k];
    }
    let ratio = 2f64.powf(1.0 / 6.0);
    let mag: Vec<f32> = (0..bins)
        .map(|k| {
            let lo = ((k as f64 / ratio).floor() as usize).min(bins - 1);
            let hi = ((k as f64 * ratio).ceil() as usize).clamp(lo + 1, bins);
            let p = (prefix[hi] - prefix[lo]) / (hi - lo) as f64;
            let g = 1.0 / p.max(1e-9).sqrt();
            (g as f32).clamp(0.25, 4.0)
        })
        .collect();
    minimum_phase(&mag, N, 384)
}

/// FIR à phase minimale à partir d'un module (méthode du cepstre réel).
pub fn minimum_phase(mag: &[f32], n: usize, out_len: usize) -> Vec<f32> {
    let mut planner = RealFftPlanner::<f32>::new();
    let fwd = planner.plan_fft_forward(n);
    let inv = planner.plan_fft_inverse(n);
    let mut logm: Vec<Complex<f32>> = mag.iter().map(|m| Complex::new(m.max(1e-6).ln(), 0.0)).collect();
    let mut cep = vec![0.0; n];
    inv.process(&mut logm, &mut cep).expect("ifft");
    let inv_n = 1.0 / n as f32;
    let mut folded = vec![0.0; n];
    folded[0] = cep[0] * inv_n;
    for i in 1..n / 2 {
        folded[i] = 2.0 * cep[i] * inv_n;
    }
    folded[n / 2] = cep[n / 2] * inv_n;
    let mut spec = fwd.make_output_vec();
    fwd.process(&mut folded, &mut spec).expect("fft");
    for c in spec.iter_mut() {
        let e = c.re.exp();
        *c = Complex::new(e * c.im.cos(), e * c.im.sin());
    }
    spec[0].im = 0.0;
    let last = spec.len() - 1;
    spec[last].im = 0.0;
    let mut h = vec![0.0; n];
    inv.process(&mut spec, &mut h).expect("ifft");
    h.truncate(out_len);
    let fade = out_len / 8;
    for i in 0..out_len {
        h[i] *= inv_n;
        if i >= out_len - fade {
            let t = (i - (out_len - fade)) as f32 / fade as f32;
            h[i] *= 0.5 * (1.0 + (PI * t).cos());
        }
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn energy(v: &[f32]) -> f32 {
        v.iter().map(|x| x * x).sum()
    }

    fn first_peak(v: &[f32]) -> usize {
        let m = v.iter().fold(0.0f32, |a, b| a.max(b.abs()));
        v.iter().position(|x| x.abs() > 0.5 * m).unwrap()
    }

    #[test]
    fn source_on_right_reaches_right_ear_first_and_louder() {
        let [l, r] = hrir(90.0, 0.0, 48000.0, BASE_OFFSET, HRIR_LEN);
        assert!(first_peak(&r) + 10 < first_peak(&l));
        assert!(energy(&r) > energy(&l));
    }

    #[test]
    fn frontal_source_is_symmetric() {
        let [l, r] = hrir(0.0, 0.0, 48000.0, BASE_OFFSET, HRIR_LEN);
        for (a, b) in l.iter().zip(r.iter()) {
            assert!((a - b).abs() < 1e-5);
        }
    }

    #[test]
    fn min_phase_flat_is_delta() {
        let mag = vec![1.0; 513];
        let h = minimum_phase(&mag, 1024, 64);
        assert!((h[0] - 1.0).abs() < 1e-3);
        assert!(h[1..].iter().all(|v| v.abs() < 1e-3));
    }
}
