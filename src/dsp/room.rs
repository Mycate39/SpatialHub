//! Construction des réponses impulsionnelles binaurales (BRIR) de chaque haut-parleur virtuel :
//! son direct (HRTF) + premières réflexions d'une pièce rectangulaire (sources images).
//! La réverbération tardive est faite en temps réel par le FDN (voir `reverb.rs`).

use super::hrtf::{self, BASE_OFFSET, HEAD_RADIUS, HRIR_LEN, SPEED_OF_SOUND};
use super::layout::{self, Speaker};
use super::util::{Biquad, fft_convolve};

/// Réglages qui demandent de reconstruire les filtres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FilterParams {
    /// 0 = stéréo classique, 1 = spatialisation complète.
    pub intensity: f32,
    /// 0 = petite pièce mate, 1 = grande pièce.
    pub room: f32,
    /// 0 = scène serrée, 1 = scène large.
    pub width: f32,
    /// Rendu pour enceintes (moins de pièce, la vraie pièce en ajoute).
    pub speakers: bool,
}

impl Default for FilterParams {
    fn default() -> Self {
        Self { intensity: 0.8, room: 0.4, width: 0.5, speakers: false }
    }
}

/// Réponses [gauche, droite] pour chaque canal d'entrée.
pub struct Brirs {
    pub irs: Vec<[Vec<f32>; 2]>,
}

/// Durée maximale des BRIR (secondes).
pub const MAX_IR_SECONDS: f32 = 0.09;

pub fn ir_len(fs: f32) -> usize {
    (MAX_IR_SECONDS * fs).ceil() as usize
}

/// Retard du chemin « sec », aligné sur le son direct d'une source frontale.
pub fn dry_delay(fs: f32) -> usize {
    (BASE_OFFSET + HEAD_RADIUS / SPEED_OF_SOUND * fs).round() as usize
}

struct Geometry {
    size: [f32; 3],
    listener: [f32; 3],
}

impl Geometry {
    fn new(room: f32) -> Self {
        let s = room.clamp(0.0, 1.0);
        let size = [4.0 + 6.0 * s, 3.5 + 4.5 * s, 2.5 + 0.8 * s];
        let listener = [0.55 * size[0], 0.5 * size[1], 1.2];
        Self { size, listener }
    }

    /// Position d'un haut-parleur à `radius` mètres, ramenée à l'intérieur de la pièce.
    fn speaker_pos(&self, az: f32, el: f32, radius: f32) -> [f32; 3] {
        let (x, y, z) = hrtf::unit_vector(az, el);
        let dir = [x, y, z];
        let mut r = radius;
        for i in 0..3 {
            if dir[i].abs() > 1e-4 {
                let wall = if dir[i] > 0.0 { self.size[i] - 0.3 } else { 0.3 };
                let t = (wall - self.listener[i]) / dir[i];
                if t > 0.0 {
                    r = r.min(t);
                }
            }
        }
        [0, 1, 2].map(|i| self.listener[i] + dir[i] * r)
    }
}

/// Position de l'image d'ordre `n` sur un axe de longueur `d`.
fn image_coord(n: i32, s: f32, d: f32) -> f32 {
    let base = n as f32 * d;
    if n.rem_euclid(2) == 0 { base + s } else { base + d - s }
}

/// Coefficient de réflexion cumulé pour `n` réflexions sur un axe.
fn axis_reflection(axis: usize, n: i32, wall: f32, floor: f32, ceiling: f32) -> f32 {
    if n == 0 {
        return 1.0;
    }
    if axis < 2 {
        return wall.powi(n.abs());
    }
    // Axe vertical : alternance sol / plafond.
    let a = n.unsigned_abs();
    let (first, second) = if n < 0 { (floor, ceiling) } else { (ceiling, floor) };
    let mut g = 1.0;
    for i in 0..a {
        g *= if i % 2 == 0 { first } else { second };
    }
    g
}

/// Ajoute la HRIR d'une direction dans `dst` avec un retard (fractionnaire) et un gain.
fn add_hrir(dst: &mut [Vec<f32>; 2], az: f32, el: f32, delay: f32, gain: f32, fs: f32, lp: Option<f32>) {
    let start = delay.floor() as usize;
    if start >= dst[0].len() {
        return;
    }
    let frac = delay - start as f32;
    let mut tmp = vec![0.0; HRIR_LEN];
    for (ear, buf) in dst.iter_mut().enumerate() {
        hrtf::ear_response(az, el, ear == 1, fs, BASE_OFFSET + frac, &mut tmp);
        if let Some(fc) = lp {
            Biquad::lowpass(fs, fc, 0.707).process_slice(&mut tmp);
        }
        for (i, v) in tmp.iter().enumerate() {
            if let Some(d) = buf.get_mut(start + i) {
                *d += v * gain;
            }
        }
    }
}

/// Fréquence de séparation graves / reste.
pub const BASS_CROSSOVER_HZ: f32 = 120.0;

/// Filtre de Linkwitz-Riley d'ordre 4 (deux Butterworth en cascade) : les sorties passe-bas et
/// passe-haut se recombinent avec une amplitude plate.
fn lr4(buf: &mut [f32], fs: f32, lowpass: bool) {
    for _ in 0..2 {
        let mut f = if lowpass {
            Biquad::lowpass(fs, BASS_CROSSOVER_HZ, std::f32::consts::FRAC_1_SQRT_2)
        } else {
            Biquad::highpass(fs, BASS_CROSSOVER_HZ, std::f32::consts::FRAC_1_SQRT_2)
        };
        f.process_slice(buf);
    }
}

/// Construit les BRIR pour une disposition et des réglages donnés.
pub fn build(layout: &[Speaker], fs: f32, p: &FilterParams) -> Brirs {
    let len = ir_len(fs);
    let geo = Geometry::new(p.room);
    let radius = 1.4 + 0.8 * p.room;
    let mut er_gain = 0.15 + 1.1 * p.room;
    if p.speakers {
        er_gain *= 0.35;
    }
    let front_angle = layout::direction(Speaker::FrontRight, layout, p.width).map(|d| d.0).unwrap_or(30.0);
    let eq = hrtf::timbre_eq(fs, front_angle);
    let dry_d = dry_delay(fs);

    // Partie « mouillée » (spatialisée) de chaque canal.
    let mut wet: Vec<[Vec<f32>; 2]> = Vec::with_capacity(layout.len());
    for &sp in layout {
        let mut ir = [vec![0.0; len], vec![0.0; len]];
        match layout::direction(sp, layout, p.width) {
            None => {
                // Caisson de basses : passe-bas, même niveau dans les deux oreilles.
                for buf in ir.iter_mut() {
                    buf[dry_d] = 0.5;
                    let mut lp = Biquad::lowpass(fs, 120.0, 0.707);
                    lp.process_slice(buf);
                }
            }
            Some((az, el)) => {
                add_hrir(&mut ir, az, el, 0.0, 1.0, fs, None);
                let src = geo.speaker_pos(az, el, radius);
                let l = geo.listener;
                let d0 = ((src[0] - l[0]).powi(2) + (src[1] - l[1]).powi(2) + (src[2] - l[2]).powi(2)).sqrt();
                for i in -2i32..=2 {
                    for j in -2i32..=2 {
                        for k in -2i32..=2 {
                            let order = i.abs() + j.abs() + k.abs();
                            if order == 0 || order > 2 {
                                continue;
                            }
                            let img = [
                                image_coord(i, src[0], geo.size[0]),
                                image_coord(j, src[1], geo.size[1]),
                                image_coord(k, src[2], geo.size[2]),
                            ];
                            let v = [img[0] - l[0], img[1] - l[1], img[2] - l[2]];
                            let d = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
                            let delay = (d - d0) / SPEED_OF_SOUND * fs;
                            if delay + HRIR_LEN as f32 >= len as f32 {
                                continue;
                            }
                            let refl = axis_reflection(0, i, 0.72, 0.3, 0.6)
                                * axis_reflection(1, j, 0.72, 0.3, 0.6)
                                * axis_reflection(2, k, 0.72, 0.3, 0.6);
                            let gain = d0 / d * refl * er_gain;
                            let r_az = v[1].atan2(v[0]).to_degrees();
                            let r_el = (v[2] / d).asin().to_degrees();
                            add_hrir(&mut ir, r_az, r_el, delay, gain, fs, Some(9000.0 / order as f32));
                        }
                    }
                }
                for buf in ir.iter_mut() {
                    *buf = fft_convolve(buf, &eq, len);
                }
            }
        }
        wet.push(ir);
    }

    // Normalisation : l'énergie d'un canal avant égale celle du chemin sec.
    let reference = layout
        .iter()
        .position(|s| *s == Speaker::FrontLeft)
        .or_else(|| layout.iter().position(|s| *s != Speaker::Lfe))
        .unwrap_or(0);
    let e: f32 = wet[reference].iter().flat_map(|b| b.iter()).map(|v| v * v).sum();
    let norm = if e > 1e-9 { 1.0 / e.sqrt() } else { 1.0 };

    // Mélange avec le chemin sec selon l'intensité.
    let k = p.intensity.clamp(0.0, 1.0);
    let search = (dry_d + HRIR_LEN).min(len);
    let irs = layout
        .iter()
        .zip(wet)
        .map(|(&sp, mut ir)| {
            if sp == Speaker::Lfe {
                return ir;
            }
            let (gl, gr) = layout::downmix_gains(sp);
            for buf in ir.iter_mut() {
                buf.iter_mut().for_each(|v| *v *= norm * k);
            }
            if k < 1e-3 {
                // Effet coupé : stéréo classique exacte.
                ir[0][dry_d] += gl;
                ir[1][dry_d] += gr;
                return ir;
            }
            // Le chemin sec est calé sur l'arrivée du son direct à l'oreille la plus proche :
            // sinon, son mélange avec le son spatialisé creuse des trous dans le spectre.
            let ipsi = if ir[0][..search].iter().map(|v| v * v).sum::<f32>()
                >= ir[1][..search].iter().map(|v| v * v).sum::<f32>()
            {
                0
            } else {
                1
            };
            let pos = ir[ipsi][..search]
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
                .map(|(i, _)| i)
                .unwrap_or(dry_d);
            for (ear, buf) in ir.iter_mut().enumerate() {
                let g = if ear == 0 { gl } else { gr };
                buf[pos] += (1.0 - k) * g;
                // Graves : on n'en perçoit pas la direction, ils restent tels quels (stéréo
                // d'origine), sans les creux des réflexions. Filtres de Linkwitz-Riley 4.
                lr4(buf, fs, false);
                let mut low = vec![0.0; len];
                low[pos] = g;
                lr4(&mut low, fs, true);
                buf.iter_mut().zip(&low).for_each(|(v, l)| *v += l);
            }
            ir
        })
        .collect();
    Brirs { irs }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_intensity_is_plain_downmix() {
        let layout = layout::layout_from_mask(2, 3);
        let p = FilterParams { intensity: 0.0, ..Default::default() };
        let b = build(&layout, 48000.0, &p);
        let d = dry_delay(48000.0);
        assert!((b.irs[0][0][d] - 1.0).abs() < 1e-6);
        assert!(b.irs[0][1].iter().all(|v| v.abs() < 1e-6));
    }

    #[test]
    fn full_intensity_has_reflections() {
        let layout = layout::layout_from_mask(8, 0x63F);
        let p = FilterParams { intensity: 1.0, room: 1.0, ..Default::default() };
        let b = build(&layout, 48000.0, &p);
        assert_eq!(b.irs.len(), 8);
        let late: f32 = b.irs[0][0][600..].iter().map(|v| v * v).sum();
        assert!(late > 1e-4, "{late}");
        assert!(b.irs.iter().all(|ir| ir.iter().all(|e| e.iter().all(|v| v.is_finite()))));
    }

    #[test]
    fn image_coordinates() {
        assert_eq!(image_coord(0, 1.0, 4.0), 1.0);
        assert_eq!(image_coord(1, 1.0, 4.0), 7.0);
        assert_eq!(image_coord(-1, 1.0, 4.0), -1.0);
        assert_eq!(image_coord(2, 1.0, 4.0), 9.0);
    }
}

#[cfg(test)]
mod diagnostics {
    use super::*;

    fn db(a: f32, b: f32) -> f32 {
        10.0 * ((a + 1e-12) / (b + 1e-12)).log10()
    }

    /// Réponse en fréquence (dB, par rapport au son d'origine) de l'oreille gauche pour un son
    /// stéréo « au centre » (FL = FR), comme une basse de musique.
    /// `cargo test --release diag_freq -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn diag_freq() {
        use realfft::RealFftPlanner;
        let fs = 48000.0;
        let n = 1 << 15;
        let layout = layout::layout_from_mask(8, 0x63F);
        let fl = layout.iter().position(|s| *s == Speaker::FrontLeft).unwrap();
        let fr = layout.iter().position(|s| *s == Speaker::FrontRight).unwrap();
        let bands = [31.5f32, 63.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];
        print!("{:>18}", "");
        for f in bands {
            print!("{f:>8.0}");
        }
        println!();
        for (name, room, intensity, width) in
            [("jeu", 0.3, 0.8, 0.45), ("musique", 0.35, 0.6, 0.6), ("film", 0.5, 0.85, 0.55)]
        {
            let p = FilterParams { intensity, room, width, speakers: false };
            let b = build(&layout, fs, &p);
            for (label, chans) in [("centre (FL+FR)", vec![fl, fr]), ("FL seul", vec![fl])] {
                let mut t = vec![0.0f32; n];
                for &c in &chans {
                    for (i, v) in b.irs[c][0].iter().enumerate() {
                        t[i] += v;
                    }
                }
                let mut planner = RealFftPlanner::<f32>::new();
                let fft = planner.plan_fft_forward(n);
                let mut spec = fft.make_output_vec();
                fft.process(&mut t, &mut spec).unwrap();
                // Référence : le son d'origine sur l'oreille gauche (gain 1).
                print!("{:>8} {label:>9}", name);
                for f in bands {
                    let lo = (f / 2f32.powf(1.0 / 6.0) / fs * n as f32) as usize;
                    let hi = ((f * 2f32.powf(1.0 / 6.0) / fs * n as f32) as usize).max(lo + 1);
                    let p: f32 = spec[lo..hi].iter().map(|c| c.norm_sqr()).sum::<f32>() / (hi - lo) as f32;
                    print!("{:>8.1}", 10.0 * p.log10());
                }
                // Rugosité : écart type du spectre en 1/12 d'octave entre 200 Hz et 10 kHz
                // (les creux et pics fins donnent le son « creux », « dans un tube »).
                let mut vals = Vec::new();
                let mut f = 200.0f32;
                while f < 10000.0 {
                    let lo = (f / 2f32.powf(1.0 / 24.0) / fs * n as f32) as usize;
                    let hi = ((f * 2f32.powf(1.0 / 24.0) / fs * n as f32) as usize).max(lo + 1);
                    let p: f32 = spec[lo..hi].iter().map(|c| c.norm_sqr()).sum::<f32>() / (hi - lo) as f32;
                    vals.push(10.0 * p.log10());
                    f *= 2f32.powf(1.0 / 12.0);
                }
                let m = vals.iter().sum::<f32>() / vals.len() as f32;
                let sd = (vals.iter().map(|v| (v - m).powi(2)).sum::<f32>() / vals.len() as f32).sqrt();
                println!("   rugosité {sd:.2} dB");
            }
        }
    }

    /// Rugosité (son « creux ») du centre selon l'intensité et la largeur, pièce du mode Jeu.
    /// `cargo test --release diag_grid -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn diag_grid() {
        use realfft::RealFftPlanner;
        let fs = 48000.0;
        let n = 1 << 15;
        let layout = layout::layout_from_mask(8, 0x63F);
        let fl = layout.iter().position(|s| *s == Speaker::FrontLeft).unwrap();
        let fr = layout.iter().position(|s| *s == Speaker::FrontRight).unwrap();
        for room in [0.15f32, 0.3] {
            for width in [0.3f32, 0.45, 0.6] {
                for intensity in [1.0f32, 0.85, 0.7] {
                    let p = FilterParams { intensity, room, width, speakers: false };
                    let b = build(&layout, fs, &p);
                    let mut t = vec![0.0f32; n];
                    for c in [fl, fr] {
                        for (i, v) in b.irs[c][0].iter().enumerate() {
                            t[i] += v;
                        }
                    }
                    let mut planner = RealFftPlanner::<f32>::new();
                    let fft = planner.plan_fft_forward(n);
                    let mut spec = fft.make_output_vec();
                    fft.process(&mut t, &mut spec).unwrap();
                    let mut vals = Vec::new();
                    let mut f = 200.0f32;
                    while f < 10000.0 {
                        let lo = (f / 2f32.powf(1.0 / 24.0) / fs * n as f32) as usize;
                        let hi = ((f * 2f32.powf(1.0 / 24.0) / fs * n as f32) as usize).max(lo + 1);
                        let p: f32 = spec[lo..hi].iter().map(|c| c.norm_sqr()).sum::<f32>() / (hi - lo) as f32;
                        vals.push(10.0 * p.log10());
                        f *= 2f32.powf(1.0 / 12.0);
                    }
                    let m = vals.iter().sum::<f32>() / vals.len() as f32;
                    let sd = (vals.iter().map(|v| (v - m).powi(2)).sum::<f32>() / vals.len() as f32).sqrt();
                    println!("pièce {room:.2} largeur {width:.2} intensité {intensity:.2} : rugosité {sd:.2} dB");
                }
            }
        }
    }

    /// `cargo test --release diag_ild -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn diag_ild() {
        let fs = 48000.0;
        let layout = layout::layout_from_mask(8, 0x63F);
        let split = (0.004 * fs) as usize + dry_delay(fs);
        for (name, room, intensity) in
            [("anéchoïque", 0.0, 1.0), ("jeu", 0.15, 1.0), ("musique", 0.35, 0.6), ("film", 0.5, 0.85)]
        {
            let p = FilterParams { intensity, room, width: 0.5, speakers: false };
            let b = build(&layout, fs, &p);
            print!("{name:>11}:");
            for (i, sp) in layout.iter().enumerate() {
                if *sp == Speaker::Lfe {
                    continue;
                }
                let e = |ear: usize, r: std::ops::Range<usize>| b.irs[i][ear][r].iter().map(|v| v * v).sum::<f32>();
                let n = b.irs[i][0].len();
                let ild = db(e(0, 0..n), e(1, 0..n));
                let drr = db(e(0, 0..split) + e(1, 0..split), e(0, split..n) + e(1, split..n));
                print!("  {sp:?} ILD {ild:+.1} DRR {drr:+.1}");
            }
            println!();
        }
    }
}
