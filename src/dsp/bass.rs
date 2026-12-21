//! Basses « franches et distinctes », à la manière des petites enceintes intelligentes :
//!
//! - **basses serrées** : bosse large sur le bas du spectre (60 Hz avec un casque ou un caisson,
//!   100 Hz pour de petites enceintes qui ne descendent pas plus bas) ;
//! - **séparation** : léger creux vers 250 Hz, la zone qui rend le grave « boueux » et le mélange
//!   aux voix ;
//! - **harmoniques** (petites enceintes sans caisson) : on fabrique les harmoniques 2 et 3 des
//!   basses que les enceintes ne savent pas jouer ; l'oreille reconstitue la fondamentale
//!   (« fondamentale absente »), on entend donc la note de basse sans que la membrane ait à la
//!   produire. Le très grave inutile est coupé, ce qui laisse de la marge au reste ;
//! - **sonie** : plus le volume est bas, plus les basses sont renforcées (l'oreille y est moins
//!   sensible à faible niveau).
//!
//! Tout est lissé bloc par bloc et sans allocation : utilisable dans le fil audio.

use super::util::Biquad;
use std::f32::consts::FRAC_1_SQRT_2;

/// Renfort maximal des basses (curseur à 100 %), en dB.
pub const BOOST_DB: f32 = 8.0;
/// Creux maximal vers 250 Hz, en dB.
pub const MUD_CUT_DB: f32 = 3.0;
/// Renfort supplémentaire maximal quand le volume est au plus bas, en dB.
pub const LOUDNESS_DB: f32 = 6.0;
/// Amplitude maximale des harmoniques ajoutées (plafond doux).
const HARM_CAP: f32 = 0.15;
/// Niveau des harmoniques à 100 % (par rapport aux basses d'origine).
const HARM_GAIN: f32 = 0.5;
/// Pas de lissage par bloc.
const STEP: f32 = 0.01;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BassParams {
    /// 0 = désactivé, 1 = effet complet.
    pub amount: f32,
    /// Petites enceintes sans caisson : harmoniques + coupure du très grave.
    pub small_speakers: bool,
    /// Renfort lié au volume, en dB (0 = volume au maximum ou inconnu).
    pub loudness_db: f32,
}

#[cfg(test)]
impl BassParams {
    pub const OFF: BassParams = BassParams { amount: 0.0, small_speakers: false, loudness_db: 0.0 };
}

/// Renfort lié au volume de sortie (0..1, échelle du curseur de Windows).
pub fn loudness_for_volume(amount: f32, volume: Option<f32>) -> f32 {
    match volume {
        Some(v) => LOUDNESS_DB * amount.clamp(0.0, 1.0) * (1.0 - v.clamp(0.0, 1.0)),
        None => 0.0,
    }
}

pub struct BassEnhancer {
    fs: f32,
    /// Valeurs appliquées (lissées) : effet, part « petites enceintes », sonie.
    amount: f32,
    small: f32,
    loud: f32,
    boost: [Biquad; 2],
    mud: [Biquad; 2],
    rumble: [Biquad; 2],
    /// Chaîne des harmoniques (mono) : extraction des basses, puis filtrage des harmoniques.
    h_in: [Biquad; 4],
    h_out: [Biquad; 4],
    env: f32,
    env_attack: f32,
    env_release: f32,
}

impl BassEnhancer {
    pub fn new(fs: f32) -> Self {
        let mut s = Self {
            fs,
            amount: 0.0,
            small: 0.0,
            loud: 0.0,
            boost: [Biquad::identity(); 2],
            mud: [Biquad::identity(); 2],
            rumble: [Biquad::identity(); 2],
            // Filtres d'ordre 4 (Linkwitz-Riley) : entrée proche d'une sinusoïde, et rien des
            // harmoniques élevées (le « grésillement ») ne sort au-dessus de 250 Hz.
            h_in: lr4_band(fs, 40.0, 90.0),
            h_out: lr4_band(fs, 80.0, 250.0),
            env: 0.0,
            env_attack: 1.0 - (-1.0 / (0.005 * fs)).exp(),
            env_release: 1.0 - (-1.0 / (0.08 * fs)).exp(),
        };
        s.design();
        s
    }

    fn design(&mut self) {
        let (a, s) = (self.amount, self.small);
        // Petites enceintes : la bosse remonte un peu (80 Hz), là où elles jouent encore.
        let boost_hz = 60.0 + 20.0 * s;
        let boost = Biquad::peaking(self.fs, boost_hz, 0.8, a * BOOST_DB + self.loud);
        let mud = Biquad::peaking(self.fs, 250.0, 1.2, -a * MUD_CUT_DB);
        // Coupure du très grave inutile pour de petites enceintes (20 Hz sinon : simple garde).
        let rumble = Biquad::highpass(self.fs, 20.0 + 15.0 * a * s, FRAC_1_SQRT_2);
        for ch in 0..2 {
            self.boost[ch].set_coefficients(&boost);
            self.mud[ch].set_coefficients(&mud);
            self.rumble[ch].set_coefficients(&rumble);
        }
    }

    fn approach(cur: &mut f32, target: f32, step: f32) -> bool {
        if (target - *cur).abs() < 1e-4 {
            return false;
        }
        *cur += (target - *cur).clamp(-step, step);
        true
    }

    pub fn set_params(&mut self, p: BassParams) {
        let a = p.amount.clamp(0.0, 1.0);
        let small = if p.small_speakers { 1.0 } else { 0.0 };
        let loud = if a > 0.0 { p.loudness_db.clamp(0.0, LOUDNESS_DB) } else { 0.0 };
        let mut changed = Self::approach(&mut self.amount, a, STEP);
        changed |= Self::approach(&mut self.small, small, 4.0 * STEP);
        changed |= Self::approach(&mut self.loud, loud, 0.05);
        if changed {
            self.design();
        }
    }

    pub fn is_off(&self) -> bool {
        self.amount < 1e-4 && self.loud < 1e-4
    }

    pub fn process(&mut self, l: &mut [f32], r: &mut [f32]) {
        if self.is_off() {
            return;
        }
        let harm_gain = HARM_GAIN * self.amount * self.small;
        for i in 0..l.len() {
            // Harmoniques des basses, sur le mono (les basses le sont de toute façon).
            let mut h = 0.0;
            if harm_gain > 1e-4 {
                let mut x = 0.5 * (l[i] + r[i]);
                for f in self.h_in.iter_mut() {
                    x = f.process(x);
                }
                // Amplitude lissée (moyenne de |x| x pi/2 = amplitude d'une sinusoïde) : pas de
                // saut d'un échantillon à l'autre, donc pas de bruit ajouté.
                let ax = x.abs() * std::f32::consts::FRAC_PI_2;
                let k = if ax > self.env { self.env_attack } else { self.env_release };
                self.env += k * (ax - self.env);
                if self.env > 1e-5 {
                    // Signal normalisé, puis polynômes de Tchebychev : une sinusoïde d'amplitude 1
                    // donne ses harmoniques 2 (T2, l'octave, la plus « basse ») et 3 (T3).
                    let n = (x / self.env).clamp(-1.0, 1.0);
                    let t2 = 2.0 * n * n - 1.0;
                    let t3 = 4.0 * n * n * n - 3.0 * n;
                    h = (0.8 * t2 + 0.2 * t3) * self.env;
                }
                for f in self.h_out.iter_mut() {
                    h = f.process(h);
                }
                h *= harm_gain;
                // Plafond doux : sur les grosses basses, les harmoniques (100-400 Hz, hors du
                // limiteur des graves) ne doivent pas faire travailler le limiteur général.
                h = HARM_CAP * (h / HARM_CAP).tanh();
            }
            for (ch, v) in [&mut l[i], &mut r[i]].into_iter().enumerate() {
                let y = self.rumble[ch].process(self.mud[ch].process(self.boost[ch].process(*v)));
                // Pas de baisse générale : le reste du son garde son niveau, et les crêtes de
                // basses sont tenues par le limiteur des graves seuls (dynamics::BassLimiter).
                *v = y + h;
            }
        }
    }
}

/// Passe-bande d'ordre 4 : deux passe-haut puis deux passe-bas de Butterworth.
fn lr4_band(fs: f32, lo: f32, hi: f32) -> [Biquad; 4] {
    let hp = Biquad::highpass(fs, lo, FRAC_1_SQRT_2);
    let lp = Biquad::lowpass(fs, hi, FRAC_1_SQRT_2);
    [hp, hp, lp, lp]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    const FS: f32 = 48000.0;

    fn settled(p: BassParams) -> BassEnhancer {
        let mut b = BassEnhancer::new(FS);
        for _ in 0..1000 {
            b.set_params(p);
        }
        b
    }

    /// Amplitude de la composante `f` (Goertzel) sur la seconde moitié du signal.
    fn amp_at(sig: &[f32], f: f32) -> f32 {
        let s = &sig[sig.len() / 2..];
        let k = 2.0 * (TAU * f / FS).cos();
        let (mut s1, mut s2) = (0.0f32, 0.0f32);
        for &x in s {
            let s0 = x + k * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        2.0 * (s1 * s1 + s2 * s2 - k * s1 * s2).max(0.0).sqrt() / s.len() as f32
    }

    fn run(b: &mut BassEnhancer, f: f32, a: f32) -> Vec<f32> {
        let n = 48000;
        let mut l: Vec<f32> = (0..n).map(|i| a * (TAU * f * i as f32 / FS).sin()).collect();
        let mut r = l.clone();
        b.process(&mut l, &mut r);
        l
    }

    fn gain_db(p: BassParams, f: f32) -> f32 {
        let mut b = settled(p);
        20.0 * (amp_at(&run(&mut b, f, 0.1), f) / 0.1).log10()
    }

    #[test]
    fn off_is_transparent() {
        let mut b = settled(BassParams::OFF);
        assert!(b.is_off());
        let out = run(&mut b, 60.0, 0.5);
        let reference: Vec<f32> = (0..48000).map(|i| 0.5 * (TAU * 60.0 * i as f32 / FS).sin()).collect();
        assert!(out.iter().zip(&reference).all(|(a, b)| (a - b).abs() < 1e-6));
    }

    #[test]
    fn full_range_boosts_bass_and_cleans_low_mids() {
        let p = BassParams { amount: 1.0, small_speakers: false, loudness_db: 0.0 };
        // Bosse de BOOST_DB sur les basses, sans toucher au reste.
        let g60 = gain_db(p, 60.0) - gain_db(p, 2000.0);
        assert!((g60 - BOOST_DB).abs() < 0.7, "60 Hz : {g60}");
        assert!(gain_db(p, 250.0) - gain_db(p, 2000.0) < -1.5, "250 Hz");
        assert!(gain_db(p, 2000.0).abs() < 0.3, "2 kHz inchangé");
    }

    #[test]
    fn small_speakers_get_harmonics_of_the_bass() {
        let p = BassParams { amount: 1.0, small_speakers: true, loudness_db: 0.0 };
        let mut b = settled(p);
        let out = run(&mut b, 50.0, 0.3);
        let h2 = amp_at(&out, 100.0);
        let h3 = amp_at(&out, 150.0);
        assert!(h2 > 0.012 && h3 > 0.002, "harmoniques : {h2} {h3}");
        // Pas d'harmoniques élevées (grésillement).
        assert!(amp_at(&out, 500.0) < 0.002, "500 Hz : {}", amp_at(&out, 500.0));
        // Rien d'audible ajouté dans les aigus.
        assert!(amp_at(&out, 2000.0) < 1e-3);
        // Sans le mode petites enceintes : pas d'harmoniques.
        let mut b = settled(BassParams { small_speakers: false, ..p });
        let out = run(&mut b, 50.0, 0.3);
        assert!(amp_at(&out, 100.0) < 0.003);
    }

    #[test]
    fn loudness_follows_volume() {
        assert_eq!(loudness_for_volume(1.0, Some(1.0)), 0.0);
        assert!((loudness_for_volume(1.0, Some(0.5)) - 3.0).abs() < 1e-5);
        assert_eq!(loudness_for_volume(0.0, Some(0.1)), 0.0);
        assert_eq!(loudness_for_volume(1.0, None), 0.0);
    }
}
